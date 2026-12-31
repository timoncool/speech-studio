// @vitest-environment happy-dom
import { act } from "react";
import { createInstance } from "i18next";
import { I18nextProvider } from "react-i18next";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import LintDialog from "../src/components/speech/LintDialog";
import { speechApi, type Block, type LintIssue } from "../src/lib/speech";
import { OPEN_SETTINGS_EVENT } from "../src/lib/settingsNav";
import en from "../src/locales/en.json";
import pack from "../src/locales/additions/uxpronounce.json";
import { mount } from "./support/mounted";

const labels = pack.en.uxpronounce;
const block: Block = {
  id: "line", speaker: "Speaker", text: "Hello", voice: null, direction: "", pause_ms: null,
  hidden: false, takes: [], active: null, pinned: null, error: null, note: "", marker: "", start: null, end: null,
};

beforeEach(() => { vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true); });
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function check(issues: LintIssue[], text = block.text) {
  const i18n = createInstance();
  await i18n.init({ lng: "en", resources: { en: { translation: { ...en, ...pack.en } } } });
  vi.spyOn(speechApi, "lint").mockResolvedValue({ issues });
  const jump = vi.fn();
  const close = vi.fn();
  const { container } = await mount(<I18nextProvider i18n={i18n}>
    <LintDialog pid="script" blocks={[block, { ...block, id: "second", text }]} onJump={jump} onClose={close} />
  </I18nextProvider>);
  return { container, jump, close, status: container.querySelector('[role="status"]')!.textContent };
}

it("does not promise synthesis when lint reports nothing about the model", async () => {
  const { container, status } = await check([]);
  expect(status).toContain(labels.clean);
  expect(status).toContain(labels.unverified);
  expect(container.textContent).not.toContain(en.lint.clean);
  expect(document.activeElement).toBe(container.querySelector('[role="dialog"]'));
  const summary = container.querySelector("summary")!;
  expect(summary.textContent).toContain("[pause 500ms]");
  await act(async () => summary.click());
  expect(container.querySelector("details")!.open).toBe(true);
});

it("keeps clean text separate from a missing model and opens settings only on request", async () => {
  const settings = vi.fn();
  window.addEventListener(OPEN_SETTINGS_EVENT, settings);
  try {
    const { container, status, close, jump } = await check([
      { block: "second", kind: "engine_unavailable", level: "error", detail: { engine: "Example", why: "Model not downloaded" } },
    ]);
    expect(status).toContain(labels.clean);
    expect(status).toContain(labels.unavailable);
    expect(container.textContent).toContain("Model not downloaded");
    expect(settings).not.toHaveBeenCalled();
    const models = Array.from(container.querySelectorAll("button")).find(button => button.textContent === en.speech.openModels)!;
    await act(async () => models.click());
    expect(settings).toHaveBeenCalledWith(expect.objectContaining({ detail: "models" }));
    expect(close).toHaveBeenCalledOnce();
    expect(jump).not.toHaveBeenCalled();
  } finally {
    window.removeEventListener(OPEN_SETTINGS_EVENT, settings);
  }
});

it("preserves malformed markup and jumps to the affected block", async () => {
  const { container, status, jump, close } = await check([
    { block: "second", kind: "markup", level: "warn", detail: { problem: "pause", text: "[pause bad]" } },
    { block: "second", kind: "prepare", level: "error", detail: "Invalid input" },
  ], "Hello [pause bad]");
  expect(status).toContain(labels.review);
  expect(status).not.toContain(labels.clean);
  const row = container.querySelector<HTMLButtonElement>("[data-mcp-row]")!;
  expect(row.textContent).toContain("Hello [pause bad]");
  expect(row.textContent).toContain("Invalid input");
  expect(row.textContent).toContain(labels.jump);
  await act(async () => row.click());
  expect(jump).toHaveBeenCalledWith("second");
  expect(close).toHaveBeenCalledOnce();
});

it("identifies unsupported tags without calling them malformed or the engine unavailable", async () => {
  const { container, status } = await check([
    { block: "second", kind: "tags_ignored", level: "warn", detail: { engine: "Example", tags: ["<|tone:soft|>"] } },
  ], "<|tone:soft|> Hello");
  expect(status).toContain(labels.clean);
  expect(container.textContent).not.toContain(labels.unavailable);
  const row = container.querySelector("[data-mcp-row]")!;
  expect(row.textContent).toContain(labels.unsupported);
  expect(row.textContent).toContain("Example");
  expect(row.textContent).toContain("<|tone:soft|>");
});
