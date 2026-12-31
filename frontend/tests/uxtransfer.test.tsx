// @vitest-environment happy-dom
import { act } from "react";
import { afterEach, expect, it, vi } from "vitest";
import type { ConversionRequest, VoiceEntry } from "../src/lib/api";
import { mount } from "./support/mounted";

vi.mock("../src/lib/sfx", () => ({ playSfx: vi.fn() }));

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function setup(missing = false) {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const voices = ["A", "B", "C"].map(name => ({
    name, revision: name + "1", audio_revision: name + "2",
    card: { consent: "own", kind: "clone", lang: "en" },
  } as VoiceEntry));
  const route = missing ? { model: "rvc_f16", task: "vc", selection_reason: "missing_release" } :
    { route_id: "manual", profile_stage: "vc", profile_slug: "base", model: "Base", generation: "g",
      running: true, usable: true, selectable: true, planned_backend: "cpu" };
  const requests: ConversionRequest[] = [];
  vi.stubGlobal("fetch", async (url: string, init?: RequestInit) => {
    const path = new URL(url, location.href).pathname;
    switch (path) {
      case "/settings/ui-lang":
      case "/journal": return Response.json({});
      case "/voices": return Response.json({ voices, broken: [] });
      case "/engine/capabilities": return Response.json({ engine_capabilities: { schema: 1, routes: [route] } });
      case "/voices/transfer":
        requests.push(JSON.parse(String(init?.body)));
        return Response.json({ job_id: "replace-" + requests.length });
      default: throw new Error(path);
    }
  });
  const { api } = await import("../src/lib/api");
  const { default: VoiceTransfer } = await import("../src/components/voices/VoiceTransfer");
  const { default: i18n } = await import("../src/lib/i18n");
  const play = vi.spyOn(HTMLMediaElement.prototype, "play").mockResolvedValue();
  const { container } = await mount(<VoiceTransfer source={voices[0]} onClose={vi.fn()} onKept={vi.fn()} />);
  const dialog = () => container.querySelector<HTMLElement>('[role="dialog"]')!;
  const button = (label: string) => [...dialog().querySelectorAll("button")].find(item => item.textContent === label)!;
  const click = async (label: string) => {
    expect(button(label).disabled).toBe(false);
    await act(async () => button(label).click());
  };
  const edit = async (field: HTMLTextAreaElement | HTMLSelectElement | HTMLInputElement, value: string) => {
    await act(async () => {
      Object.getOwnPropertyDescriptor(Object.getPrototypeOf(field), "value")!.set!.call(field, value);
      field.dispatchEvent(new Event(field instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
    });
  };
  return { dialog, button, click, edit, play, requests, api, t: i18n.t.bind(i18n) };
}

it("switches without starting playback or a job and preserves both sets of fields", async () => {
  const { dialog, button, click, edit, play, requests, t } = await setup();
  expect(button(t("uxtransfer.text")).getAttribute("aria-pressed")).toBe("true");
  await edit(dialog().querySelector("textarea")!, "draft");
  await click(t("uxtransfer.replace"));
  expect(button(t("uxtransfer.replace")).getAttribute("aria-pressed")).toBe("true");
  expect(dialog().querySelector("textarea")).toBeNull();
  expect(dialog().textContent).toContain(t("uxtransfer.source", { name: "A" }));
  expect(dialog().textContent).toContain(t("uxtransfer.target"));
  const [target, method] = dialog().querySelectorAll("select");
  await edit(target, "B");
  await edit(method, "manual");
  await edit(dialog().querySelectorAll<HTMLInputElement>('input[type="number"]')[1], "12000");
  await click(t("uxtransfer.text"));
  expect(dialog().querySelector("textarea")!.value).toBe("draft");
  await click(t("uxtransfer.replace"));
  expect([...dialog().querySelectorAll("select")].map(item => item.value)).toEqual(["B", "manual"]);
  expect(dialog().querySelectorAll<HTMLInputElement>('input[type="number"]')[1].value).toBe("12000");
  expect(button(t("voices.transferGenerate")).disabled).toBe(false);
  expect(dialog().querySelectorAll('audio[preload="none"]')).toHaveLength(2);
  expect(play).not.toHaveBeenCalled();
  expect(requests).toHaveLength(0);
});

it("directs a missing RVC release to Models instead of blaming the recording", async () => {
  const { dialog, click, button, t, requests } = await setup(true);
  await click(t("uxtransfer.replace"));
  expect(dialog().textContent).toContain(t("rvc.missing"));
  expect(dialog().textContent).toContain(t("uxtransfer.rvcHelp"));
  expect(dialog().textContent).not.toContain(t("conversion.consent"));
  expect(button(t("prefs.sections.models")).disabled).toBe(false);
  expect(button(t("voices.transferGenerate")).disabled).toBe(true);
  expect(requests).toHaveLength(0);
});

it("drops an old recipe after a manual target change and accepts only the current sample", async () => {
  const { api, dialog, click, edit, requests, t } = await setup();
  const audio = vi.spyOn(api, "voiceTransferAudio").mockResolvedValue(new Blob(["sample"]));
  const result = (index: number) => ({ id: "sample" + index, recipe: { ...requests[index], reference_id: "cut" + index } });
  vi.spyOn(api, "watchJob").mockImplementationOnce(async () => result(0))
    .mockImplementationOnce(async () => result(0)).mockImplementationOnce(async () => result(2));
  await click(t("uxtransfer.replace"));
  const [target, method] = dialog().querySelectorAll("select");
  await edit(target, "B");
  await edit(method, "manual");
  await click(t("voices.transferGenerate"));
  const preview = () => dialog().querySelector('audio[preload="metadata"]');
  expect(preview()).not.toBeNull();
  await edit(target, "C");
  expect(preview()).toBeNull();
  await click(t("voices.transferGenerate"));
  expect(dialog().querySelector('[role="alert"]')).not.toBeNull();
  expect(preview()).toBeNull();
  await click(t("voices.transferGenerate"));
  expect(requests.map(request => request.target)).toEqual(["B", "C", "C"]);
  expect(audio.mock.calls.map(([id]) => id)).toEqual(["sample0", "sample2"]);
  expect(preview()).not.toBeNull();
});
