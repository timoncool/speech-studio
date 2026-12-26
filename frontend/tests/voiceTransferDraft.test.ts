import { createElement as h } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import VoiceTransfer from "../src/components/voices/VoiceTransfer";
import { api, type VoiceEntry } from "../src/lib/api";
import { dropTransferDraft, readTransferDraft, transferKey, writeTransferDraft } from "../src/components/voices/transferDraft";
import { act_ } from "./support/mount";

vi.mock("react-i18next", async original => ({
  ...await original<typeof import("react-i18next")>(),
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }),
}));
vi.mock("../src/lib/sfx", () => ({ playSfx: vi.fn() }));

const source = { name: "Sample", card: { lang: "fr" }, audio_revision: "v1" } as VoiceEntry;
afterEach(() => {
  dropTransferDraft(transferKey(source));
  vi.useRealTimers();
  vi.restoreAllMocks();
});

async function mount(voice = source) {
  const node = document.createElement("div");
  document.body.append(node);
  const root = createRoot(node);
  const onClose = vi.fn();
  await act_(() => root.render(h(VoiceTransfer, { source: voice, onClose, onKept: vi.fn() })));
  const changeLang = (value: string) => act_(() => {
    const select = node.querySelector("select")!;
    select.value = value;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  const edit = (value: string) => act_(() => {
    const input = node.querySelector("textarea")!;
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  const close = async () => {
    await act_(() => root.unmount());
    node.remove();
  };
  return { node, changeLang, edit, onClose, close };
}

it("retains the chosen language and custom text independently per language across reopening", async () => {
  const first = await mount();
  try {
    await first.changeLang("en");
    await first.edit("My own English text.");
    await first.changeLang("ru");
    await first.edit("My own Russian-language sample.");
    await first.changeLang("en");
    expect(first.node.querySelector("textarea")!.value).toBe("My own English text.");
    await first.changeLang("ru");
    expect(first.node.querySelector("textarea")!.value).toBe("My own Russian-language sample.");
  } finally { await first.close(); }
  const second = await mount();
  try {
    expect(second.node.querySelector("select")!.value).toBe("ru");
    expect(second.node.querySelector("textarea")!.value).toBe("My own Russian-language sample.");
    await second.changeLang("en");
    expect(second.node.querySelector("textarea")!.value).toBe("My own English text.");
  } finally { await second.close(); }
});

it("does not dismiss the draft after clicking outside or closing a native control with Escape", async () => {
  const m = await mount();
  try {
    const dialog = m.node.querySelector<HTMLElement>('[role="dialog"]')!;
    await act_(() => dialog.parentElement!.click());
    await act_(() => window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })));
    expect(m.onClose).not.toHaveBeenCalled();
    await act_(() => dialog.querySelector<HTMLButtonElement>('button[aria-label="a11y.close"]')!.click());
    expect(m.onClose).toHaveBeenCalledTimes(1);
  } finally { await m.close(); }
});

it("does not restore a preview handle across dialogs on the legacy server contract", async () => {
  vi.spyOn(api, "voiceTransfer").mockResolvedValue({ job_id: "job" });
  vi.spyOn(api, "watchJob").mockResolvedValue({ id: "preview" });
  const first = await mount();
  try {
    await act_(() => [...first.node.querySelectorAll("button")].find(b => b.textContent === "voices.transferGenerate")!.click());
    expect(first.node.querySelector("audio")).not.toBeNull();
  } finally { await first.close(); }
  const second = await mount();
  try {
    expect(second.node.querySelector("audio")).toBeNull();
    expect(second.node.textContent).not.toContain("voices.designKeep");
  } finally { await second.close(); }
});

it("isolates drafts by source revision, expires them and bounds the number held in memory", () => {
  vi.useFakeTimers();
  const key = transferKey(source);
  const draft = { lang: "en", texts: { en: "Draft" }, name: "Sample EN" };
  writeTransferDraft(key, draft);
  expect(readTransferDraft(transferKey({ ...source, audio_revision: "v2" }))).toBeUndefined();
  expect(readTransferDraft(key)).toEqual(draft);
  for (let i = 0; i < 8; i++) writeTransferDraft("draft-" + i, draft);
  expect(readTransferDraft(key)).toBeUndefined();
  vi.advanceTimersByTime(3600000);
  expect(readTransferDraft("draft-7")).toBeUndefined();
});
