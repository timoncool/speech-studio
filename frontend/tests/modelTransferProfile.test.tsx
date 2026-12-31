// @vitest-environment happy-dom
import { act } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import type { VoiceEntry } from "../src/lib/api";

vi.mock("../src/lib/sfx", () => ({ playSfx: vi.fn() }));

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function setup(available = true) {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const voices = ["A", "B"].map(name => ({
    name, revision: name + "1", audio_revision: name + "2", card: { consent: "own", lang: "en", kind: "clone" },
  } as VoiceEntry));
  const requests: Record<string, unknown>[] = [];
  const saved: unknown[] = [];
  const route = { route_id: "route", model: "Base", profile_stage: "vc", profile_slug: "base",
    generation: "g1", running: true, usable: true, selectable: true, planned_backend: "cpu" };
  vi.stubGlobal("fetch", async (url: string, init?: RequestInit) => {
    const path = new URL(url, location.href).pathname;
    switch (path) {
      case "/settings/ui-lang":
      case "/journal": return Response.json({});
      case "/voices": return Response.json({ voices, broken: [] });
      case "/engine/capabilities": return Response.json({ engine_capabilities: { schema: 1,
        routes: available ? [route] : [{ ...route, profile_stage: "tts" }] } });
      case "/voices/transfer":
        requests.push(JSON.parse(String(init?.body)));
        return Response.json({ job_id: "conversion" + requests.length });
      case "/voices/transfer/sample": return new Response(new Blob(["sample"], { type: "audio/wav" }));
      case "/voices/transfer/keep":
        saved.push(JSON.parse(String(init?.body)));
        return Response.json({ voice: { name: "Copy" } });
      default: throw new Error(path);
    }
  });
  const { api } = await import("../src/lib/api");
  const { default: VoiceTransfer } = await import("../src/components/voices/VoiceTransfer");
  const { default: i18n } = await import("../src/lib/i18n");
  const onKept = vi.fn();
  const { container } = await mount(<VoiceTransfer source={voices[0]} onClose={vi.fn()} onKept={onKept} />);
  const button = (label: string) => [...container.querySelectorAll("button")].find(b => b.textContent === label)!;
  const click = async (label: string) => {
    expect(button(label).disabled).toBe(false);
    await act(async () => button(label).click());
  };
  const edit = async (element: HTMLInputElement | HTMLSelectElement, value: string) => {
    await act(async () => {
      Object.getOwnPropertyDescriptor(Object.getPrototypeOf(element), "value")!.set!.call(element, value);
      element.dispatchEvent(new Event(element instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
    });
  };
  await click(i18n.t("uxtransfer.replace"));
  expect(container.querySelector("textarea")).toBeNull();
  const generate = i18n.t("voices.transferGenerate");
  const keep = i18n.t("conversion.keep");
  const select = async () => {
    const [target, method] = container.querySelectorAll("select");
    await edit(target, "B");
    await edit(method, "route");
  };
  const preview = () => container.querySelector(`audio[aria-label="${i18n.t("voices.transferPreview")}"]`);
  return { api, i18n, container, button, click, edit, requests, saved, onKept, generate, keep, select, preview };
}

it("never substitutes a reading for a missing VC route and reopens text mode", async () => {
  const { container, i18n, button, click, generate, requests } = await setup(false);
  expect(container.textContent).toContain(i18n.t("conversion.missing"));
  expect(button(i18n.t("prefs.sections.models"))).toBeDefined();
  expect(button(generate).disabled).toBe(true);
  await click(i18n.t("uxtransfer.text"));
  expect(container.querySelector("textarea")?.value).toBeTruthy();
  expect(requests).toHaveLength(0);
});

it("uses native frames, discards the previous cut and saves only the played selection", async () => {
  const { api, container, select, edit, click, button, generate, keep, saved, requests, onKept, preview } = await setup();
  vi.spyOn(api, "watchJob").mockImplementation(async () => ({
    id: "trial" + requests.length, recipe: { ...requests.at(-1), reference_id: "cut" + requests.length },
  }));
  await select();
  await click(generate);
  expect(preview()).not.toBeNull();
  const end = container.querySelectorAll<HTMLInputElement>('input[type="number"]')[1];
  await edit(end, "12000");
  expect(preview()).toBeNull();
  await click(generate);
  expect(requests[1]).toEqual({ mode: "conversion", source: "A", source_revision: "A1",
    target: "B", target_revision: "B1", method: "route", generation: "g1", span: { start: 0, end: 12000 } });
  await edit(container.querySelector<HTMLInputElement>('input[maxlength="48"]')!, "Copy");
  expect(button(keep).disabled).toBe(true);
  await act(async () => { preview()!.dispatchEvent(new Event("ended")); });
  expect(saved).toHaveLength(0);
  await click(keep);
  expect(saved).toEqual([{ id: "trial2", name: "Copy", reference_id: "cut2", generation: "g1" }]);
  expect(onKept).toHaveBeenCalledWith("Copy");
});

it("rejects a mismatched trial and never offers a cancelled output", async () => {
  const { api, container, select, click, generate, saved, preview } = await setup();
  const { JobCancelledError } = await import("../src/lib/api");
  vi.spyOn(api, "watchJob").mockResolvedValueOnce({ id: "other", recipe: { mode: "conversion", generation: "old" } })
    .mockRejectedValueOnce(new JobCancelledError());
  await select();
  await click(generate);
  expect(container.querySelector('[role="alert"]')).not.toBeNull();
  await click(generate);
  expect(preview()).toBeNull();
  expect(saved).toHaveLength(0);
});
