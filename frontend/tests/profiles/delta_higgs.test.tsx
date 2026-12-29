// @vitest-environment happy-dom
import { act } from "react";
import { createInstance } from "i18next";
import { I18nextProvider } from "react-i18next";
import { afterEach, beforeAll, expect, it, vi } from "vitest";
import ModelSpeechProfile from "../../src/components/speech/ModelSpeechProfile";
import ProfileSlot from "../../src/components/ProfileSlot";
import { Renderer } from "../../src/components/profiles/delta_higgs";
import { api, SELECTION_CHANGED, type SetupStatus } from "../../src/lib/api";
import { resolveProfile, type ModelRoute, type Package } from "../../src/lib/modelRoutes";
import messages from "../../src/locales/additions/model_delta_higgs.json";
import { mount } from "../support/mounted";

const language = createInstance();
beforeAll(async () => {
  await language.init({ lng: "en", resources: { en: { translation: messages.en } } });
});
afterEach(() => { vi.restoreAllMocks(); });

function fixture() {
  const release_id = "c6e9db5a2062c15accc1b9bfa54d927bbdb124dc";
  const route_id = "r1-" + "a".repeat(64);
  const pkg: Package = {
    unitId: "higgs", release_id, variant: "q8_0", route_id, generation: "first",
    selected: true, installed: true, busy: false, downloadBytes: 0, package: null,
    files: [{ fileId: "higgs-weights", bytes: 12, missing: false }],
  };
  const route: ModelRoute = {
    route_id, release_id, profile_slug: "delta_higgs", profile_stage: "tts", task: "clon",
    engine: "audio.cpp", family: "higgs_audio_tts", model: "higgs", mode: "streaming",
    generation: pkg.generation, runningReleaseId: release_id, packages: [pkg], selectable: true,
    running: true, usable: true, requested_backend: "cpu", planned_backend: "cpu", backend: "cpu",
    requested_device: null, actual_device: null, identity_reason: null, selection_reason: null,
    reason: null, profile_params: { session: {}, request: {} },
  };
  return { pkg, route, values: { route_id, session: {}, request: {} } };
}

it("mounts the registered slot without offering unverified fields or streaming retry", async () => {
  const { pkg, route, values } = fixture();
  const binding = resolveProfile([route], route, pkg, "tts");
  expect(binding?.Renderer).toBe(Renderer);
  const change = vi.fn();
  const { container } = await mount(<I18nextProvider i18n={language}>
    <ProfileSlot binding={binding} values={values} allowed onChange={change} />
  </I18nextProvider>);
  expect(container.textContent).toContain(messages.en.modelDeltaHiggs.unavailable);
  expect(container.textContent).toContain(messages.en.modelDeltaHiggs.telemetry);
  expect(container.querySelector("input,select")).toBeNull();
  expect(change).not.toHaveBeenCalled();
  expect(resolveProfile([route], route, pkg, "asr")).toBeNull();
  pkg.release_id = "other";
  expect(resolveProfile([route], route, pkg, "tts")).toBeNull();
});

it("rejects missing and switched targets even on the same backend", () => {
  const { pkg, route } = fixture();
  const resolve = () => resolveProfile([route], route, pkg, "tts");
  route.requestedTargetId = route.plannedTargetId = "first";
  expect(resolve()).toBeNull();
  route.targets = ["first", "second"].map(targetId => ({
    targetId, kind: "cpu", backend: "cpu", capability: "tts", state: "ready",
    reason: null, requiredBytes: 1, availableBytes: 2,
  }));
  route.revision = pkg.revision = "current";
  route.runningTargetId = pkg.targetId = "first";
  expect(resolve()?.Renderer).toBe(Renderer);
  route.plannedTargetId = route.requestedTargetId = "second";
  expect(resolve()).toBeNull();
});

it("keeps the saved choice across refresh, ignores a late response and permits clearing it", async () => {
  const { route, values } = fixture();
  const status = (row: ModelRoute) => ({ engine_capabilities: { schema: 1, routes: [row] } } as unknown as SetupStatus);
  let finish!: (value: SetupStatus) => void;
  const pending = new Promise<SetupStatus>(resolve => { finish = resolve; });
  vi.spyOn(api, "setupStatus").mockReturnValueOnce(pending)
    .mockResolvedValueOnce(status({ ...route, runningReleaseId: "other" }))
    .mockResolvedValue(status(route));
  const change = vi.fn();
  const view = <I18nextProvider i18n={language}>
    <ModelSpeechProfile value={values} onChange={change} />
  </I18nextProvider>;
  const { container, unmount } = await mount(view);
  const refresh = () => act(async () => { window.dispatchEvent(new Event(SELECTION_CHANGED)); });
  await refresh();
  await act(async () => { finish(status(route)); });
  expect(container.querySelector('option[value="profile"]')?.hasAttribute("disabled")).toBe(true);
  await refresh();
  expect(container.textContent).toContain(messages.en.modelDeltaHiggs.unavailable);
  expect(change).not.toHaveBeenCalled();
  await unmount();
  const reopened = await mount(view);
  const select = reopened.container.querySelector("select")!;
  expect(select.value).toBe("profile");
  await act(async () => {
    select.value = "";
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(change).toHaveBeenCalledOnce();
  expect(change.mock.calls[0]).toEqual([]);
});
