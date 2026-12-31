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

const route_id = "r1-" + "c".repeat(64);
const first = "t1-" + "a".repeat(64);
const second = "t1-" + "b".repeat(64);

function route(card?: string) {
  const model = "meanvc2_120ms_40ms_q4_k";
  const release_id = "isolated";
  return {
    route_id, model, release_id, task: "vc", mode: "offline", profile_slug: "meanvc2", profile_stage: "vc",
    engine: "audio.cpp", family: "meanvc2", generation: "one", planned_backend: "cpu", backend: "cpu",
    running: true, usable: true, selectable: true,
    profile_params: { session: {}, request: { seed: { type: "integer", minimum: 0, maximum: Number.MAX_SAFE_INTEGER } } },
    ...(card && { requestedTargetId: card, plannedTargetId: card, runningTargetId: card, revision: "1",
      targets: [first, second].map(targetId => ({ targetId, kind: "cpu", state: "ready", backend: "cpu" })) }),
    packages: [{ route_id, release_id, generation: "one", unitId: model, variant: "q4_k",
      installed: true, selected: true, targetId: card, revision: card && "1" }],
  };
}

async function open(row: object) {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const voices = ["One", "Two"].map(name => ({ name, revision: name + "1", audio_revision: name + "2",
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
        return Response.json({ job_id: "mean-" + requests.length });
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
    for (const [index, value] of ["Two", route_id].entries()) {
      const select = container.querySelectorAll("select")[index];
      await act(async () => {
        select.value = value;
        select.dispatchEvent(new Event("change", { bubbles: true }));
      });
    }
    return container.querySelector<HTMLInputElement>('input[type="number"]')!;
  }
  return { preview, choose, click, container, unmount, api, requests, JobCancelledError,
    generate: i18n.t("voices.transferGenerate"), cancel: i18n.t("jobs.cancel") };
}

it("keeps the seed across cancellation and retry, scoped to the selected device", async () => {
  const ui = await open(route(first));
  const input = await ui.choose();
  expect(input.value).toBe("42");
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, "17");
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  let stop: () => void;
  vi.spyOn(ui.api, "watchJob").mockImplementationOnce(() => new Promise<never>((_, reject) => {
    stop = () => reject(new ui.JobCancelledError());
  })).mockImplementation(async () => ({ id: "result", recipe: { ...ui.requests.at(-1), reference_id: "sample" } }));
  const cancel = vi.spyOn(ui.api, "cancelJob").mockImplementation(async id => {
    stop();
    return { id, status: "cancelled" as const };
  });
  await ui.click(ui.generate);
  await ui.click(ui.cancel);
  expect(cancel).toHaveBeenCalledWith("mean-1");
  expect(ui.preview()).toBeNull();
  await ui.click(ui.generate);
  expect(ui.requests[0]).toEqual({ mode: "conversion", method: route_id, generation: "one",
    source: "One", source_revision: "One1", target: "Two", target_revision: "Two1",
    meanvc2: { release_id: "isolated", targetId: first, plannedTargetId: first, revision: "1", seed: 17 } });
  expect(ui.requests[1]).toEqual(ui.requests[0]);
  expect(ui.preview()).not.toBeNull();
  await ui.unmount();
  const reopened = await open(route(first));
  expect((await reopened.choose()).value).toBe("17");
  await reopened.unmount();
  const changed = await open(route(second));
  expect((await changed.choose()).value).toBe("42");
});

it("supports routes without target fields and rejects a late generation", async () => {
  const ui = await open(route());
  await ui.choose();
  vi.spyOn(ui.api, "watchJob").mockImplementation(async () => ({
    id: "old", recipe: { ...ui.requests[0], generation: "old", reference_id: "old" },
  }));
  await ui.click(ui.generate);
  expect(ui.requests[0].meanvc2?.targetId).toBeNull();
  expect(ui.preview()).toBeNull();
  expect(ui.container.querySelector('[role="alert"]')).not.toBeNull();
});

it.each([
  { model: "meanvc2_cstr" }, { profile_stage: "tts" }, { mode: "streaming" },
  { pendingTargetId: second }, { targets: [] }, { runningTargetId: second },
  { release_id: "foreign" }, { usable: false },
])("rejects an incompatible route %o", async change => {
  const ui = await open({ ...route(first), ...change });
  expect(ui.container.querySelector('[role="alert"]')).not.toBeNull();
  expect(ui.container.querySelector("select")).toBeNull();
  expect(ui.requests).toHaveLength(0);
});
