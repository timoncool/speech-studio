// @vitest-environment happy-dom
import { act } from "react";
import { afterAll, afterEach, expect, it, vi } from "vitest";
import ListeningProfile from "../../src/components/listening/ListeningProfile";
import { useListeningRoutes } from "../../src/components/listening/engines";
import { api, type Capabilities, type EngineRoute } from "../../src/lib/api";
import i18n from "../../src/lib/i18n";
import type { Start } from "../../src/lib/listen";
import { resolveProfile, type ModelRoute } from "../../src/lib/modelRoutes";
import { mount } from "../support/mounted";

vi.hoisted(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("fetch", async (url: string) => {
    if (url !== "/settings/ui-lang") throw new Error(url);
    return new Response(null, { status: 204 });
  });
});
afterEach(() => { vi.restoreAllMocks(); });
afterAll(() => { vi.unstubAllGlobals(); });

function inventory(routes: EngineRoute[]): Capabilities {
  return {
    device: "cpu", tts_quant: "", asr_model: "", asr_label: "", ffmpeg: true,
    languages: ["ru"], voice_modes: [], asr_engines: ["whisper"],
    engine_capabilities: { schema: 1, routes },
  };
}

function Listening({ value, onChange }: { value: Start; onChange: (next: Start) => void }) {
  const routes = useListeningRoutes(value);
  return <ListeningProfile value={value} routes={routes} onChange={onChange} />;
}

const turbo = {
  engine: "audio.cpp", family: "crisperwhisper", model: "crisperwhisper_2_turbo_q8_0",
  route_id: "turbo", task: "asr", mode: "offline", selectable: false,
  selection_reason: "missing_release", packages: [],
};
const nyra = {
  ...turbo, family: "nyra_forced_aligner", model: "nyra_forced_aligner_q8_0",
  route_id: "nyra", task: "align",
};

it("refuses both unavailable choices and preserves the existing Whisper choice on retry", async () => {
  const probe = vi.spyOn(api, "capabilities").mockResolvedValue(inventory([turbo, nyra]))
    .mockRejectedValueOnce(new Error("offline"));
  const change = vi.fn();
  const { container } = await mount(<Listening value={{ engine: "whisper", lang: "ru" }} onChange={change} />);
  const retry = container.querySelector<HTMLButtonElement>('[role="alert"] button')!;
  await act(async () => retry.click());
  expect(probe).toHaveBeenCalledTimes(2);
  for (const row of [turbo, nyra]) {
    const option = container.querySelector<HTMLOptionElement>(`option[value="${row.route_id}"]`)!;
    expect(option.disabled).toBe(true);
    expect(option.textContent).toContain("missing_release");
    const select = option.closest("select")!;
    expect(select.value).toBe(row === turbo ? "whisper" : "");
    await act(async () => {
      select.value = row.route_id;
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });
  }
  expect(change).not.toHaveBeenCalled();
  const lang = container.querySelector<HTMLSelectElement>(`select[aria-label="${i18n.t("speech.lang")}"]`)!;
  await act(async () => {
    lang.value = "en";
    lang.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(change).toHaveBeenCalledWith({ engine: "whisper", lang: "en", profiles: undefined });
});

function foreignProbe() {
  return {
    ...turbo, selectable: true, selection_reason: undefined, profile_slug: "crisper", profile_stage: "asr" as const,
    running: true, usable: true, release_id: "foreign", generation: "old", identity_reason: null,
    requested_backend: "cuda", planned_backend: "cuda", backend: "cuda", reason: null,
    requested_device: null, actual_device: null, revision: "first",
    requestedTargetId: "card-a", plannedTargetId: "card-a", runningTargetId: "card-a",
    targets: ["card-a", "card-b"].map(targetId => ({
      targetId, kind: "gpu", backend: "cuda", capability: "asr", state: "ready",
      reason: null, requiredBytes: null, availableBytes: null,
    })),
    profile_params: { session: {}, request: { return_timestamps: { type: "boolean" as const } } },
    packages: [{
      route_id: turbo.route_id, unitId: "crisperwhisper-turbo", variant: "turbo", release_id: "foreign",
      generation: "old", installed: true, selected: true, busy: false, downloadBytes: 0,
      files: [], package: null, targetId: "card-a", revision: "first",
    }],
  };
}

it("ignores a late probe after closing and reopening on another target", async () => {
  let finish!: (result: Capabilities) => void;
  const pending = new Promise<Capabilities>(resolve => { finish = resolve; });
  vi.spyOn(api, "capabilities").mockReturnValueOnce(pending).mockResolvedValue(inventory([turbo, nyra]));
  const change = vi.fn();
  const first = await mount(<Listening value={{ engine: "whisper", lang: "ru" }} onChange={change} />);
  await first.unmount();
  const value: Start = { engine: "", lang: "ru", profiles: { asr: { route_id: "turbo", targetId: "card-b" } } };
  const { container } = await mount(<Listening value={value} onChange={change} />);
  await act(async () => { finish(inventory([foreignProbe()])); });
  expect(container.querySelector('[role="alert"]')).not.toBeNull();
  expect(container.querySelector<HTMLOptionElement>('option[value="turbo"]')?.disabled).toBe(true);
  expect(change).not.toHaveBeenCalled();
});

it("mounts the registered warning through Listening and ProfileSlot even for a falsely ready release", async () => {
  const row = foreignProbe();
  vi.spyOn(api, "capabilities").mockResolvedValue(inventory([row]));
  const change = vi.fn();
  const value: Start = { engine: "", lang: "ru", profiles: { asr: { route_id: "turbo", targetId: "card-a" } } };
  const { container } = await mount(<Listening value={value} onChange={change} />);
  expect(container.querySelector('[role="status"]')?.textContent).toBe(i18n.t("modelCrisper.missingRelease"));
  expect(container.querySelector("input")).toBeNull();
  expect(change).not.toHaveBeenCalled();
});

it("discards mismatched stages, releases and stale targets on the same backend", () => {
  const row: ModelRoute = { ...foreignProbe(), selection_reason: null };
  const pkg = row.packages[0];
  expect(resolveProfile([row], row, pkg, "live")).toBeNull();
  expect(resolveProfile([row], row, pkg, "asr")).not.toBeNull();
  row.release_id = "new";
  expect(resolveProfile([row], row, pkg, "asr")).toBeNull();
  row.release_id = pkg.release_id;
  row.targets = [];
  expect(resolveProfile([row], row, pkg, "asr")).toBeNull();
  row.targets = foreignProbe().targets;
  row.plannedTargetId = row.requestedTargetId = "card-b";
  expect(resolveProfile([row], row, pkg, "asr")).toBeNull();
});
