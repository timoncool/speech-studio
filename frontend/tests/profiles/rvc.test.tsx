// @vitest-environment happy-dom
import { act } from "react";
import { afterEach, expect, it, vi } from "vitest";
import type { ConversionRequest, VoiceEntry } from "../../src/lib/api";
import { mount } from "../support/mounted";

vi.mock("../../src/lib/sfx", () => ({ playSfx: vi.fn() }));

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const route_id = "r1-" + "a".repeat(64);
const cardA = "t1-" + "a".repeat(64);
const cardB = "t1-" + "b".repeat(64);
function route(card?: string) {
  const release_id = "isolated";
  const model = "rvc_f16";
  return {
    route_id, release_id, model, engine: "audio.cpp", family: "rvc", task: "vc", mode: "offline",
    profile_slug: "rvc", profile_stage: "vc", generation: "g1", planned_backend: "cpu", backend: "cpu",
    running: true, usable: true, selectable: true,
    profile_params: { session: {}, request: {
      voice_id: { type: "string", enum: ["chocola", "default"] },
      pitch_extractor: { type: "string", enum: ["rmvpe"] },
      semitone_shift: { type: "integer", minimum: -24, maximum: 24 },
      unvoiced_protection: { type: "number", minimum: 0, maximum: 1 },
      retrieval_blend: { type: "number", minimum: 0, maximum: 1 },
    } },
    ...(card && { requestedTargetId: card, plannedTargetId: card, runningTargetId: card, revision: "one",
      targets: [cardA, cardB].map(targetId => ({ targetId, kind: "cpu", state: "ready", backend: "cpu" })) }),
    packages: [{ route_id, release_id, unitId: model, variant: "f16", selected: true, installed: true,
      generation: "g1", targetId: card, revision: card && "one" }],
  };
}

async function setup(row: object) {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const voices = ["A"].map(name => ({ name, revision: name + "1", audio_revision: name + "2",
    card: { lang: "ru", kind: "clone", consent: "own" } } as VoiceEntry));
  const requests: ConversionRequest[] = [];
  vi.stubGlobal("fetch", async (url: string, init?: RequestInit) => {
    const path = new URL(url, location.href).pathname;
    switch (path) {
      case "/settings/ui-lang":
      case "/journal": return Response.json({});
      case "/voices": return Response.json({ voices, broken: [] });
      case "/engine/capabilities": return Response.json({ engine_capabilities: { schema: 1, routes: [row] } });
      case "/voices/transfer":
        requests.push(JSON.parse(String(init?.body)));
        return Response.json({ job_id: "rvc-" + requests.length });
      case "/voices/transfer/sample": return new Response(new Blob(["pcm"], { type: "audio/wav" }));
      default: throw new Error(path);
    }
  });
  const { api, JobCancelledError } = await import("../../src/lib/api");
  const { default: VoiceTransfer } = await import("../../src/components/voices/VoiceTransfer");
  const { default: i18n } = await import("../../src/lib/i18n");
  const { container, unmount } = await mount(<VoiceTransfer source={voices[0]} onClose={vi.fn()} onKept={vi.fn()} />);
  const button = (label: string) => [...container.querySelectorAll("button")].find(b => b.textContent === label)!;
  const click = async (label: string) => {
    expect(button(label).disabled).toBe(false);
    await act(async () => button(label).click());
  };
  await click(i18n.t("uxtransfer.replace"));
  const preview = () => container.querySelector<HTMLAudioElement>(`audio[aria-label="${i18n.t("voices.transferPreview")}"]`);
  async function choose() {
    for (const [index, value] of [route_id, "chocola"].entries()) {
      const control = container.querySelectorAll("select")[index];
      await act(async () => {
        control.value = value;
        control.dispatchEvent(new Event("change", { bubbles: true }));
      });
    }
  }
  const number = (i: number) => container.querySelectorAll<HTMLInputElement>('input[type="number"]')[i];
  const edit = async (i: number, value: string) => {
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(number(i), value);
      number(i).dispatchEvent(new Event("input", { bubbles: true }));
    });
  };
  return { preview, choose, api, JobCancelledError, requests, button, click, i18n, number, edit, unmount, container,
    generate: i18n.t("voices.transferGenerate") };
}

it("passes the slot values only to VC, cancels and retries with the same packaged voice", async () => {
  const { choose, api, JobCancelledError, requests, button, click, i18n, edit, preview, generate, unmount } =
    await setup(route(cardA));
  await choose();
  await edit(1, "1.1");
  expect(button(generate).disabled).toBe(true);
  await edit(1, "0.4");
  await edit(0, "-2");
  await edit(2, "0.8");
  let cancel: () => void;
  vi.spyOn(api, "watchJob").mockImplementationOnce(() => new Promise<never>((_, reject) => {
    cancel = () => reject(new JobCancelledError());
  })).mockImplementation(async () => ({ id: "trial", recipe: { ...requests.at(-1), reference_id: "cut" } }));
  const stop = vi.spyOn(api, "cancelJob").mockImplementation(async id => {
    cancel();
    return { id, status: "cancelled" as const };
  });
  await click(generate);
  await click(i18n.t("jobs.cancel"));
  expect(stop).toHaveBeenCalledWith("rvc-1");
  expect(preview()).toBeNull();
  await click(generate);
  expect(requests[0]).toEqual({ mode: "conversion", method: route_id, generation: "g1", source: "A",
    target: "chocola", source_revision: "A1", target_revision: "isolated",
    rvc: { release_id: "isolated", targetId: cardA, plannedTargetId: cardA, revision: "one",
      options: { voice_id: "chocola", pitch_extractor: "rmvpe", semitone_shift: -2,
        unvoiced_protection: 0.4, retrieval_blend: 0.8 } } });
  expect(requests[1]).toEqual(requests[0]);
  expect(preview()).not.toBeNull();
  await edit(0, "3");
  expect(preview()).toBeNull();
  await unmount();
  const reopened = await setup(route(cardA));
  await reopened.choose();
  expect(reopened.number(0).value).toBe("3");
});

it("rejects a reply for another target on the same backend", async () => {
  const { choose, api, requests, click, container, preview, generate } = await setup(route(cardB));
  await choose();
  vi.spyOn(api, "watchJob").mockImplementation(async () => ({
    id: "old", recipe: { ...requests[0], reference_id: "old",
      rvc: { ...requests[0].rvc, plannedTargetId: cardA } },
  }));
  await click(generate);
  expect(preview()).toBeNull();
  expect(container.querySelector('[role="alert"]')).not.toBeNull();
});

it("accepts a verified route without device fields", async () => {
  const { choose, button, generate, number } = await setup(route());
  await choose();
  expect(number(1).value).toBe("0.33");
  expect(button(generate).disabled).toBe(false);
});

it("keeps only an explicitly named, heard preview", async () => {
  const { choose, api, requests, click, container, preview, generate, button, i18n } = await setup(route());
  await choose();
  vi.spyOn(api, "watchJob").mockImplementation(async () => ({
    id: "heard", recipe: { ...requests[0], reference_id: "reference" },
  }));
  const keep = vi.spyOn(api, "voiceTransferKeep").mockResolvedValue({ voice: { name: "Copy" } as VoiceEntry });
  await click(generate);
  const name = container.querySelector<HTMLInputElement>("input[maxlength]")!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(name, "Copy");
    name.dispatchEvent(new Event("input", { bubbles: true }));
  });
  expect(button(i18n.t("conversion.keep")).disabled).toBe(true);
  await act(async () => {
    preview()!.dispatchEvent(new Event("ended"));
  });
  expect(keep).not.toHaveBeenCalled();
  await click(i18n.t("conversion.keep"));
  expect(keep).toHaveBeenCalledWith("heard", "Copy", undefined, { reference_id: "reference", generation: "g1" });
});

it("reports an unapproved release without exposing a voice or a download", async () => {
  const { button, container, generate, i18n } = await setup({
    model: "rvc_f16", task: "vc", profile_slug: null, profile_stage: null, release_id: null,
    selectable: false, selection_reason: "missing_release",
  });
  expect(container.textContent).toContain(i18n.t("rvc.missing"));
  expect(container.querySelector("select")).toBeNull();
  expect(button(generate).disabled).toBe(true);
});

it.each([
  { model: "other" }, { profile_stage: "tts" }, { task: "svc" }, { profile_params: { session: {}, request: {} } },
  { targets: [] }, { release_id: "other" }, { pendingTargetId: cardB }, { usable: false },
])("blocks a mismatched or unavailable route %o", async patch => {
  const { button, generate, container } = await setup({ ...route(), ...patch });
  expect(button(generate).disabled).toBe(true);
  expect(container.querySelector("select")).toBeNull();
});
