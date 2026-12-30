// @vitest-environment happy-dom
import { act, createElement } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import type { TransferReference, VoiceEntry } from "../src/lib/api";
import type { TransferDrafts } from "../src/components/voices/transferDraft";

vi.mock("../src/lib/sfx", () => ({ playSfx: vi.fn() }));

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function setup() {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("fetch", vi.fn(async (url: string) => {
    const path = new URL(url, location.href).pathname;
    if (path === "/settings/ui-lang" || path === "/journal") return Response.json({});
    throw new Error(path);
  }));
  const { api, ApiError } = await import("../src/lib/api");
  const { default: VoiceTransfer } = await import("../src/components/voices/VoiceTransfer");
  const { default: i18n } = await import("../src/lib/i18n");
  const drafts: TransferDrafts = new Map();
  const onClose = vi.fn();
  const screen = (name = "A", revision = "1", windowDrafts = drafts) => createElement(VoiceTransfer, {
    source: { name, revision, original: true, card: { lang: "zh", variant_of: "" } } as VoiceEntry,
    drafts: windowDrafts, onClose, onKept: vi.fn(),
  });
  const view = await mount(screen());
  const { container } = view;
  const button = (text: string) => [...container.querySelectorAll("button")].reverse().find(b => b.textContent === text)!;
  const click = async (text: string) => act(async () => button(text).click());
  const change = async (field: HTMLInputElement | HTMLTextAreaElement, value: string) => {
    await act(async () => {
      Object.getOwnPropertyDescriptor(Object.getPrototypeOf(field), "value")!.set!.call(field, value);
      field.dispatchEvent(new Event("input", { bubbles: true }));
    });
  };
  const escape = () => act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
  const generate = vi.spyOn(api, "voiceTransfer").mockResolvedValue({ job_id: "job" });
  vi.spyOn(api, "watchJob").mockResolvedValueOnce({ id: "one" }).mockResolvedValueOnce({ id: "two" });
  const audio = vi.spyOn(api, "voiceTransferAudio").mockResolvedValue(new Blob(["wave"]));
  return { ...view, drafts, screen, onClose, change, click, button, escape, generate, audio, api, ApiError, t: i18n.t.bind(i18n) };
}

it("isolates window and revision, restores unfinished fields and confirms only the active reset", async () => {
  const { container, drafts, screen, rerender, change, click, escape, onClose, t } = await setup();
  const storage = vi.spyOn(Storage.prototype, "setItem");
  const text = () => container.querySelector("textarea")!;
  const other = await mount(screen("A", "1", new Map()));
  await change(text(), "edited");
  await click(t("clipCompare.add"));
  const range = () => container.querySelectorAll<HTMLInputElement>('input[type="number"]');
  await change(range()[0], "123");
  await change(range()[1], "16003");
  await change(container.querySelectorAll("textarea")[1], "transcript");
  expect(other.container.querySelector("textarea")!.value).not.toBe("edited");
  await rerender(screen("B"));
  await change(text(), "second");
  await rerender(screen("A", "2"));
  expect(text().value).not.toBe("edited");
  await rerender(screen());
  expect([...range()].map(input => input.value)).toEqual(["123", "16003"]);
  expect(container.querySelectorAll("textarea")[1].value).toBe("transcript");
  const buttons = container.querySelectorAll("button");
  buttons[0].focus();
  act(() => { buttons[0].dispatchEvent(new KeyboardEvent("keydown", { key: "Tab", shiftKey: true, bubbles: true })); });
  expect(document.activeElement).toBe(buttons[buttons.length - 1]);
  act(() => { document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key: "Tab", bubbles: true })); });
  expect(document.activeElement).toBe(buttons[0]);
  await click(t("voices.resetTransfer"));
  await escape();
  expect(onClose).not.toHaveBeenCalled();
  expect(document.activeElement?.textContent).toBe(t("voices.resetTransfer"));
  await escape();
  expect(onClose).toHaveBeenCalledOnce();
  await rerender(null);
  await rerender(screen());
  expect(text().value).toBe("edited");
  await click(t("voices.resetTransfer"));
  await click(t("voices.resetTransfer"));
  expect(drafts.size).toBe(1);
  expect(text().value).not.toBe("edited");
  await rerender(screen("B"));
  expect(text().value).toBe("second");
  expect(storage).not.toHaveBeenCalled();
});

it("rechecks IDs without substituting a neighbour, stops detached players and never autoplays", async () => {
  const { container, rerender, screen, button, click, generate, audio, ApiError, onClose, t } = await setup();
  const play = vi.spyOn(HTMLMediaElement.prototype, "play").mockResolvedValue();
  const first = button(t("voices.transferGenerate"));
  await act(async () => { first.click(); first.click(); });
  expect(generate).toHaveBeenCalledOnce();
  const player = container.querySelector("audio")!;
  const pause = vi.spyOn(player, "pause");
  player.currentTime = 1.25;
  await act(async () => (container.firstElementChild as HTMLElement).click());
  expect(onClose).toHaveBeenCalledOnce();
  await rerender(null);
  expect(pause).toHaveBeenCalled();
  await rerender(screen());
  const resumed = container.querySelector("audio")!;
  resumed.dispatchEvent(new Event("loadedmetadata"));
  expect(resumed.currentTime).toBe(1.25);
  await click(t("voices.designAgain"));
  await rerender(null);
  audio.mockImplementation(async id => {
    if (id === "two") throw new ApiError("transfer_gone", "Expired");
    return new Blob(["available"]);
  });
  await rerender(screen());
  expect(audio.mock.calls.slice(-2).map(([id]) => id)).toEqual(["one", "two"]);
  expect(container.querySelector("audio")).toBeNull();
  expect(container.textContent).not.toContain(t("voices.designKeep"));
  await click(t("voices.transferPreview") + " 1");
  expect(container.querySelector("audio")).not.toBeNull();
  await rerender(null);
  let finish!: (blob: Blob) => void;
  audio.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  await rerender(screen());
  await rerender(null);
  expect(audio.mock.calls.at(-1)![2].aborted).toBe(true);
  await act(async () => finish(new Blob(["late"])));
  expect(play).not.toHaveBeenCalled();
});

it("restores the engine, mode and stress after rechecking a clip without substituting a missing pair", async () => {
  const { container, drafts, screen, rerender, change, click, button, generate, audio, api, ApiError, t } = await setup();
  const other = { engine: "other", mode: "ref_text", max_samples: 32000 } as const;
  const chosen = { engine: "qwen3-tts-ru", mode: "timbre", max_samples: 32000 } as const;
  let modes: TransferReference["modes"] = [other, chosen];
  let revision = 0;
  vi.spyOn(api, "voiceTransferReference").mockImplementation(async request => ({
    ...request, draft: "transcript", modes, rate: 16000, max_samples: 32000, expires_in_s: 60,
    reference_id: "clip" + ++revision, generation: "generation" + revision,
  }));
  const prepare = async () => {
    await click(t("clipCompare.prepare"));
    await click(t("clipCompare.use"));
  };
  const select = () => [...container.querySelectorAll("select")].find(field =>
    field.getAttribute("aria-label") === t("clipCompare.source") ||
    field.closest("label")?.textContent?.includes(t("clipCompare.modes")))!;
  const choose = (value: string) => act(() => {
    select().value = value;
    select().dispatchEvent(new Event("change", { bubbles: true }));
  });
  const stress = () => container.querySelector<HTMLInputElement>('input[type="checkbox"]')!;
  const expire = async () => {
    await rerender(null);
    audio.mockRejectedValueOnce(new ApiError("transfer_gone", "Expired"));
    await rerender(screen());
    expect(container.querySelectorAll("textarea")[1].value).toBe("transcript");
  };
  await click(t("clipCompare.add"));
  await change(container.querySelectorAll<HTMLInputElement>('input[type="number"]')[1], "16000");
  await prepare();
  choose("1");
  act(() => stress().click());
  await rerender(null);
  await rerender(screen());
  expect(select().value).toBe("1");
  expect(stress().checked).toBe(true);

  await expire();
  modes = [chosen, other];
  await prepare();
  expect(select().value).toBe("0");
  expect(stress().checked).toBe(true);

  await expire();
  modes = [other, { ...chosen, mode: "ref_text" }, { ...other, mode: "timbre" }];
  await prepare();
  await rerender(null);
  await rerender(screen());
  expect(select().value).toBe("");
  expect(container.textContent).toContain(t("voices.transferModeUnavailable"));
  expect(button(t("voices.transferGenerate")).disabled).toBe(true);
  await click(t("voices.transferGenerate"));
  expect(generate).not.toHaveBeenCalled();
  choose("1");
  expect(button(t("voices.transferGenerate")).disabled).toBe(false);
  await expire();
  choose("original");
  modes = [other, chosen];
  await prepare();
  expect(select().value).toBe("0");
  choose("1");
  expect(stress().checked).toBe(false);
  act(() => stress().click());
  await rerender(null);
  await rerender(screen());
  const recipe = { reference_id: "clip4", generation: "generation4", engine: chosen.engine, mode: chosen.mode, automatic_stress: true };
  vi.mocked(api.watchJob).mockReset().mockResolvedValue({ id: "sample", recipe });
  await click(t("voices.transferGenerate"));
  expect(generate).toHaveBeenCalledWith("A", "en", expect.any(String), expect.objectContaining(recipe));
  await click(t("clipCompare.reveal"));
  await click(t("voices.resetTransfer"));
  await click(t("voices.resetTransfer"));
  expect(drafts.size).toBe(0);
  expect(select()).toBeUndefined();
});
