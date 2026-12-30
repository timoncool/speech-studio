// @vitest-environment happy-dom
import { act } from "react";
import { createInstance } from "i18next";
import { I18nextProvider } from "react-i18next";
import { afterEach, beforeAll, expect, it, vi } from "vitest";
import ProfileSlot from "../../src/components/ProfileSlot";
import ModelSpeechProfile from "../../src/components/speech/ModelSpeechProfile";
import { api, SELECTION_CHANGED, type SetupStatus } from "../../src/lib/api";
import { resolveProfile, type ModelRoute, type Package } from "../../src/lib/modelRoutes";
import messages from "../../src/locales/additions/model_pocket.json";
import { mount } from "../support/mounted";

const language = createInstance();
beforeAll(async () => {
  await language.init({ lng: "ru", resources: { ru: { translation: messages.ru } } });
});
afterEach(() => { vi.restoreAllMocks(); });

function staleReceipt() {
  const route_id = "r1-" + "a".repeat(64);
  const release_id = "pocket_tts_english_q8_0";
  const pkg: Package = {
    unitId: "pocket", release_id, variant: "q8_0", route_id, generation: "old",
    selected: true, installed: true, busy: false, downloadBytes: 0, package: null,
    files: [{ fileId: "english", bytes: 12, missing: false }],
  };
  const route: ModelRoute = {
    route_id, release_id, profile_slug: "pocket", profile_stage: "tts", task: "tts",
    engine: "audio.cpp", family: "pocket_tts", model: "pocket-tts-ru", mode: "offline",
    generation: pkg.generation, runningReleaseId: release_id, packages: [pkg], selectable: true,
    running: true, usable: true, requested_backend: "cpu", planned_backend: "cpu", backend: "cpu",
    requested_device: null, actual_device: null, identity_reason: null, selection_reason: null,
    reason: null, profile_params: { session: {}, request: {} },
  };
  return { pkg, route, values: { route_id, session: {}, request: {} } };
}

it("never offers parameters even for a stale receipt claiming the English release is ready", async () => {
  const { route, pkg, values } = staleReceipt();
  const binding = resolveProfile([route], route, pkg, "tts");
  const change = vi.fn();
  const { container } = await mount(<I18nextProvider i18n={language}>
    <ProfileSlot binding={binding} values={values} allowed onChange={change} />
  </I18nextProvider>);
  expect(container.querySelector('[role="status"]')?.textContent).toBe(messages.ru.modelPocket.unavailable);
  expect(container.querySelector("input,select,button")).toBeNull();
  expect(change).not.toHaveBeenCalled();
  expect(resolveProfile([route], route, pkg, "asr")).toBeNull();
  pkg.release_id = "other";
  expect(resolveProfile([route], route, pkg, "tts")).toBeNull();
});

it("refuses absent and switched targets on the same backend", () => {
  const { route, pkg } = staleReceipt();
  route.requestedTargetId = route.plannedTargetId = "first";
  expect(resolveProfile([route], route, pkg, "tts")).toBeNull();
  route.targets = ["first", "second"].map(targetId => ({
    targetId, kind: "cpu", backend: "cpu", capability: "tts", state: "ready",
    reason: null, requiredBytes: 1, availableBytes: 2,
  }));
  route.revision = pkg.revision = "current";
  route.runningTargetId = pkg.targetId = "first";
  route.plannedTargetId = route.requestedTargetId = "second";
  expect(resolveProfile([route], route, pkg, "tts")).toBeNull();
});

it("keeps a saved choice on refresh and reopening, ignores late success and allows explicit removal", async () => {
  const { route, values } = staleReceipt();
  const status = (row: ModelRoute) => ({ engine_capabilities: { schema: 1, routes: [row] } } as unknown as SetupStatus);
  const missing = status({
    ...route, packages: [], running: false, usable: false, selectable: false, selection_reason: "missing_release",
    release_id: null, generation: null, runningReleaseId: null, profile_slug: undefined, profile_stage: undefined,
  });
  let finish!: (value: SetupStatus) => void;
  const pending = new Promise<SetupStatus>(resolve => { finish = resolve; });
  vi.spyOn(api, "setupStatus").mockReturnValueOnce(pending).mockResolvedValue(missing);
  const change = vi.fn();
  const view = <I18nextProvider i18n={language}>
    <ModelSpeechProfile value={values} onChange={change} />
  </I18nextProvider>;
  const first = await mount(view);
  await act(async () => { window.dispatchEvent(new Event(SELECTION_CHANGED)); });
  await act(async () => { finish(status(route)); });
  expect(first.container.querySelector("select")?.value).toBe("missing");
  expect(first.container.querySelector('[role="status"]')).not.toBeNull();
  await first.unmount();
  const reopened = await mount(view);
  const select = reopened.container.querySelector("select")!;
  expect(select.value).toBe("missing");
  expect(change).not.toHaveBeenCalled();
  await act(async () => {
    select.value = "";
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(change.mock.calls).toEqual([[]]);
});
