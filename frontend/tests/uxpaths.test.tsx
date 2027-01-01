// @vitest-environment happy-dom
import "./support/initialLanguage";
import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import WatchFolder from "../src/components/listening/WatchFolder";
import { api } from "../src/lib/api";
import i18n from "../src/lib/i18n";
import { listenApi, type WatchStatus } from "../src/lib/listen";
import { mount } from "./support/mounted";

const source = "C:\\A";
const output = "D:\\B" + "long".repeat(40);
const status: WatchStatus = {
  config: { folder: "", out: "", engine: "", lang: "auto", formats: ["srt", "txt"], keep: false, rules: "", digits: false },
  on: false, running: false, items: [], done: 0, errors: 0, queued: 0,
};

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("fetch", async (url: string) => {
    const path = new URL(url, "http://localhost").pathname;
    if (path === "/journal") return Response.json({ at: 1 });
    if (path !== "/engine/capabilities") throw new Error(path);
    return Response.json({ asr_engines: [], engine_capabilities: { schema: 1, routes: [{
      task: "asr", mode: "offline", route_id: "fixture", model: "fixture", family: "fixture",
      selectable: true, packages: [{ installed: true, selected: true }],
    }] } });
  });
  vi.spyOn(listenApi, "watchStatus").mockResolvedValue(status);
  vi.spyOn(listenApi, "subtitleRules").mockResolvedValue({ rules: [] });
  vi.spyOn(listenApi, "watchStart").mockResolvedValue(status);
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function click(control: HTMLElement) {
  await act(async () => {
    control.focus();
    control.click();
  });
}

function description(button: HTMLButtonElement) {
  return document.getElementById(button.getAttribute("aria-describedby")!)!.textContent;
}

async function setup() {
  const { container } = await mount(<WatchFolder start={{ engine: "", lang: "auto" }} onOpen={vi.fn()} />);
  const pick = i18n.t("listen.watchPick");
  const buttons = [...container.querySelectorAll("button")];
  const [from, to] = buttons.filter(button => button.textContent === pick);
  expect(from.getAttribute("aria-label")).toBe(i18n.t("r34folder.source", { pick }));
  expect(to.getAttribute("aria-label")).toBe(i18n.t("r34folder.destination", { pick }));
  expect(from.getAttribute("aria-label")).not.toBe(to.getAttribute("aria-label"));
  const start = buttons.find(button => button.textContent === i18n.t("listen.watchStart"))!;
  return { container, from, to, start };
}

it("keeps both paths on cancellation and returns focus to the destination picker on reset", async () => {
  const picker = vi.spyOn(api, "pickFolder").mockResolvedValueOnce({ dir: source })
    .mockResolvedValueOnce({ dir: output }).mockResolvedValue({ dir: "" });
  const { container, from, to, start } = await setup();
  expect(start.disabled).toBe(true);
  await click(from);
  expect(description(to)).toContain(i18n.t("r34folder.same"));
  expect(description(to)).toContain(source);
  await click(to);
  expect(description(to)).toBe(output);
  await click(to);
  expect(document.activeElement).toBe(to);
  await click(from);
  expect(document.activeElement).toBe(from);
  expect(description(from)).toBe(source);
  expect(description(to)).toBe(output);
  expect(picker).toHaveBeenCalledTimes(4);
  await click([...container.querySelectorAll("button")].find(button => button.textContent === i18n.t("listen.watchOutReset"))!);
  expect(document.activeElement).toBe(to);
  expect(description(to)).toContain(source);
  expect(container.textContent).not.toContain(output);
  expect(listenApi.watchStart).not.toHaveBeenCalled();
});

it("previews mode and extensions without starting, then locks both paths while submitting the exact selection", async () => {
  vi.spyOn(api, "pickFolder").mockResolvedValueOnce({ dir: source }).mockResolvedValueOnce({ dir: output });
  const { container, from, to, start } = await setup();
  await click(from);
  await click(to);
  const sample = i18n.t("r34folder.sample");
  const summary = container.querySelector("p[aria-live]")!;
  expect(summary.textContent).toContain(i18n.t("r34folder.once"));
  expect(summary.textContent).toContain(sample + ".srt");
  expect(summary.textContent).toContain(sample + ".txt");
  await click(container.querySelectorAll<HTMLInputElement>('input[type="radio"]')[1]);
  expect(summary.textContent).toContain(i18n.t("r34folder.watch"));
  const selected = [...container.querySelectorAll<HTMLInputElement>('input[type="checkbox"]')].filter(input => input.checked);
  expect(selected).toHaveLength(2);
  for (const format of selected) await click(format);
  expect(summary.textContent).toContain(i18n.t("r34folder.noFormats"));
  expect(start.disabled).toBe(true);
  await click(start);
  await click(selected[1]);
  expect(summary.textContent).not.toContain(sample + ".srt");
  expect(summary.textContent).toContain(sample + ".txt");
  expect(listenApi.watchStart).not.toHaveBeenCalled();
  let finish!: (value: WatchStatus) => void;
  vi.mocked(listenApi.watchStart).mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  await click(start);
  expect(listenApi.watchStart).toHaveBeenCalledExactlyOnceWith({ ...status.config, folder: source, out: output, formats: ["txt"], keep: true });
  expect(start.disabled && from.disabled && to.disabled).toBe(true);
  await click(start);
  expect(listenApi.watchStart).toHaveBeenCalledOnce();
  await act(async () => finish(status));
  expect(start.disabled).toBe(false);
});

it("reports picker failure without changing the destination or starting", async () => {
  vi.spyOn(api, "pickFolder").mockResolvedValueOnce({ dir: source }).mockRejectedValueOnce(new Error("picker failed"));
  const { container, from, to, start } = await setup();
  await click(from);
  expect(start.disabled).toBe(false);
  await click(to);
  expect(container.querySelector('[role="alert"]')?.textContent).toContain("picker failed");
  expect(document.activeElement).toBe(to);
  expect(description(to)).toContain(source);
  expect(listenApi.watchStart).not.toHaveBeenCalled();
});

it("keeps a restored unsupported language blocked with both paths set", async () => {
  vi.mocked(listenApi.watchStatus).mockResolvedValue({ ...status, config: { ...status.config, folder: source, out: output, lang: "xx-invalid" } });
  const { container, start, from, to } = await setup();
  expect(description(from)).toBe(source);
  expect(description(to)).toBe(output);
  expect(container.textContent).toContain(i18n.t("asrLanguageChoices.unsupported"));
  expect(start.disabled).toBe(true);
  await click(start);
  expect(listenApi.watchStart).not.toHaveBeenCalled();
});
