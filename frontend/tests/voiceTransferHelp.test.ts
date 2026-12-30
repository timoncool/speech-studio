// @vitest-environment happy-dom
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { act, createElement } from "react";
import { afterEach, expect, it, vi } from "vitest";
import type { VoiceEntry } from "../src/lib/api";
import fk026help from "../src/locales/additions/fk026help.json";
import { mount } from "./support/mounted";

const resource = vi.hoisted(() => vi.fn((text: string): string | Promise<string> => text));
vi.mock("../../docs/VOICE-TRANSFER.md?raw", async original => {
  const file = await original<{ default: string }>();
  return { get default() { return resource(file.default); } };
});

afterEach(() => {
  resource.mockReset();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

function requestTarget(input: RequestInfo | URL, init?: RequestInit) {
  const url = new URL(input instanceof Request ? input.url : input, location.href);
  const method = init?.method ?? (input instanceof Request ? input.method : "GET");
  const local = url.origin === location.origin || url.href === "http://127.0.0.1:8797/engines";
  return `${method} ${local ? url.pathname : url.href}`;
}

async function setup() {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const request = vi.fn<typeof fetch>(async (input, init) => {
    const target = requestTarget(input, init);
    if (target !== "PUT /settings/ui-lang" && target !== "GET /engines") {
      throw new Error("Unexpected request: " + target);
    }
    return Response.json({});
  });
  vi.stubGlobal("fetch", request);
  const { default: i18n, LANGS } = await import("../src/lib/i18n");
  const { default: HelpModal } = await import("../src/components/shell/HelpModal");
  const change = async (language: string) => {
    await act(async () => { await i18n.changeLanguage(language); });
    const targets = request.mock.calls.map(args => requestTarget(...args));
    expect(targets.length).toBeGreaterThan(0);
    expect(targets.every(target => target === "PUT /settings/ui-lang")).toBe(true);
    request.mockClear();
  };
  await change("en");
  const onClose = vi.fn();
  const open = async () => {
    const button = [...document.querySelectorAll("button")].find(b => b.textContent === i18n.t("transferGuide.title"))!;
    await act(async () => { button.focus(); button.click(); await vi.dynamicImportSettled(); });
    return button;
  };
  const help = async () => {
    await mount(createElement(HelpModal, { onClose }));
    // The existing engine table reads local capabilities when Help mounts.
    expect(request.mock.calls.map(args => requestTarget(...args))).toEqual(["GET /engines"]);
    request.mockClear();
  };
  return { open, change, request, LANGS, i18n, onClose, help };
}

const article = () => document.querySelector<HTMLElement>('body > div > [role="dialog"]')!;
async function loaded() {
  await vi.waitFor(async () => {
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 5)); });
    expect(article().querySelectorAll("h3")).toHaveLength(4);
  });
}
const escape = () => act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });

it("rejects nonlocal and unexpected requests even with a matching language path", async () => {
  const { request } = await setup();
  await expect(request("https://example.invalid/settings/ui-lang", { method: "PUT" })).rejects.toThrow("Unexpected request");
  await expect(request("https://example.invalid/engines")).rejects.toThrow("Unexpected request");
  await expect(request("/settings/ui-lang")).rejects.toThrow("Unexpected request");
  await expect(request("/unexpected")).rejects.toThrow("Unexpected request");
});

it("reads every local article from Help, ignoring a late result after a language switch", async () => {
  const { help, open, change, request, LANGS, i18n, onClose } = await setup();
  await help();
  let finish!: () => void;
  resource.mockImplementationOnce(text => new Promise(resolve => { finish = () => resolve(text); }));
  const button = await open();
  await vi.waitFor(() => expect(finish).toBeTypeOf("function"));
  expect(request).not.toHaveBeenCalled();
  expect(LANGS).toEqual(["en", "ru", "zh", "es", "pt", "fr", "tr"]);
  for (const language of [...LANGS.filter(l => l !== "en"), "en"] as const) {
    await change(language);
    const labels = fk026help[language].transferGuide;
    for (const name of ["title", "failed", "retry"] as const) {
      const key = `transferGuide.${name}` as const;
      expect(labels[name].trim()).not.toBe("");
      expect(labels[name]).not.toBe(key);
      expect(i18n.getResource(language, "t", key)).toBe(labels[name]);
      expect(i18n.t(key, { returnDetails: true })).toMatchObject({ usedLng: language, usedNS: "t", res: labels[name] });
    }
    expect(button.textContent).toBe(labels.title);
    expect(article().querySelector("h2")!.textContent).toBe(labels.title);
    const reader = article().querySelector<HTMLElement>('[role="region"]')!;
    expect(reader.lang).toBe(language);
    expect(reader.getAttribute("aria-label")).toBe(labels.title);
    await loaded();
    if (language === "ru") await act(async () => finish());
    expect(reader.getAttribute("aria-busy")).toBe("false");
    expect(reader.querySelector('[role="alert"]')).toBeNull();
    if (language !== "en") expect(resource).toHaveBeenCalledOnce();
    const suffix = language === "en" ? "" : "-" + language.toUpperCase();
    const file = readFileSync(join(import.meta.dirname, "../../docs", `VOICE-TRANSFER${suffix}.md`), "utf8");
    expect(file).toContain("# " + i18n.t("transferGuide.title"));
    expect(file).toContain("WeSpeaker");
    expect(file).toContain("Qwen3-TTS Base");
    for (const line of file.trim().split(/\r?\n/)) expect(article().textContent).toContain(line.replace(/^#+ /, ""));
    expect(request).not.toHaveBeenCalled();
  }
  await escape();
  expect(document.activeElement).toBe(button);
  expect(onClose).not.toHaveBeenCalled();
});

it("shows missing content without a substitute and retries only on request", async () => {
  const { help, open, request, i18n } = await setup();
  await help();
  resource.mockRejectedValueOnce(new Error("unavailable")).mockReturnValueOnce("");
  await open();
  for (let attempt = 1; attempt <= 2; attempt++) {
    await act(async () => { await vi.dynamicImportSettled(); });
    expect(article().querySelector('[role="alert"]')?.textContent).toBe(i18n.t("transferGuide.failed"));
    expect(resource).toHaveBeenCalledTimes(attempt);
    await act(async () => article().querySelector<HTMLElement>('[role="region"] button')!.click());
  }
  await loaded();
  expect(request).not.toHaveBeenCalled();
});

it("returns to the same clip draft and scroll position without restarting playback", async () => {
  const { open, change, request, i18n, onClose } = await setup();
  const { default: VoiceTransfer } = await import("../src/components/voices/VoiceTransfer");
  const { container } = await mount(createElement(VoiceTransfer, {
    source: { name: "A", revision: "1", card: { lang: "zh" } } as VoiceEntry, onClose, onKept: vi.fn(),
  }));
  await act(async () => [...container.querySelectorAll("button")].find(b => b.textContent === i18n.t("clipCompare.add"))!.click());
  const draft = container.querySelectorAll("textarea")[1];
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(draft, "sample");
    draft.dispatchEvent(new Event("input", { bubbles: true }));
  });
  const parent = container.querySelector<HTMLElement>('[role="dialog"]')!;
  const audio = parent.appendChild(document.createElement("audio"));
  const pause = vi.spyOn(audio, "pause");
  const play = vi.spyOn(audio, "play").mockResolvedValue();
  parent.scrollTop = 80;
  const button = await open();
  await loaded();
  expect(pause).toHaveBeenCalled();
  const reader = article().querySelector<HTMLElement>('[role="region"]')!;
  reader.scrollTop = 124;
  reader.dispatchEvent(new Event("scroll"));
  for (const width of [375, 1024, 375]) {
    vi.stubGlobal("innerWidth", width);
    window.dispatchEvent(new Event("resize"));
  }
  expect(request).not.toHaveBeenCalled();
  await change("fr");
  await loaded();
  await change("en");
  await loaded();
  expect(article().querySelector('[role="region"]')!.scrollTop).toBe(124);
  await act(async () => article().querySelector("button")!.click());
  expect(document.activeElement).toBe(button);
  expect(parent.scrollTop).toBe(80);
  expect(container.querySelectorAll("textarea")[1].value).toBe("sample");
  await open();
  await loaded();
  expect(article().querySelector('[role="region"]')!.scrollTop).toBe(124);
  await escape();
  expect(onClose).not.toHaveBeenCalled();
  expect(play).not.toHaveBeenCalled();
  expect(request).not.toHaveBeenCalled();
});
