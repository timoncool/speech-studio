// @vitest-environment happy-dom
import { act } from "react";
import { createInstance } from "i18next";
import { I18nextProvider } from "react-i18next";
import { afterEach, beforeAll, expect, it, vi } from "vitest";
import ProfileSlot from "../../src/components/ProfileSlot";
import ModelSpeechProfile from "../../src/components/speech/ModelSpeechProfile";
import { api, SELECTION_CHANGED, type SetupStatus } from "../../src/lib/api";
import { resolveProfile, type ModelRoute, type Package, type ProfileSelection } from "../../src/lib/modelRoutes";
import messages from "../../src/locales/additions/model_index_tail.json";
import { mount } from "../support/mounted";

const language = createInstance();
beforeAll(async () => {
  await language.init({ lng: "en", resources: { en: { translation: messages.en } } });
});
afterEach(() => { vi.restoreAllMocks(); });

function fixture() {
  const route_id = "r1-" + "a".repeat(64);
  const pkg: Package = {
    unitId: "index_tts2_q8_0", release_id: "fixture", variant: "q8_0", route_id, generation: "first",
    selected: true, installed: true, busy: false, downloadBytes: 0, package: null,
    files: [{ fileId: "weights", bytes: 12, missing: false }],
  };
  const route: ModelRoute = {
    route_id, release_id: pkg.release_id, profile_slug: "index_tail", profile_stage: "tts", task: "tts",
    engine: "audio.cpp", family: "index_tts2", model: "index_tts2", mode: "offline", languages: ["zh", "en"],
    generation: pkg.generation, runningReleaseId: pkg.release_id, packages: [pkg], selectable: true,
    running: true, usable: true, requested_backend: "cpu", planned_backend: "cpu", backend: "cpu",
    requested_device: null, actual_device: null, identity_reason: null, selection_reason: null,
    reason: null, profile_params: { session: {}, request: { trim_tail_noise: { type: "boolean" } } },
  };
  return { route, pkg, values: { route_id, session: {}, request: {} } };
}

it("sends only a request boolean when ProfileSlot receives the verified rule", async () => {
  const { route, pkg, values } = fixture();
  const resolved = resolveProfile([route], route, pkg, "tts");
  if (!resolved) throw new Error("index_tail not registered");
  const binding = { ...resolved, rules: route.profile_params };
  const change = vi.fn();
  const view = (value: ProfileSelection, allowed = true) => <I18nextProvider i18n={language}>
    <ProfileSlot binding={binding} values={value} allowed={allowed} onChange={change} />
  </I18nextProvider>;
  const { container, rerender } = await mount(view(values));
  const checkbox = () => container.querySelector<HTMLInputElement>('input[type="checkbox"]')!;
  expect(checkbox().checked).toBe(false);
  for (const flag of [true, false, true]) {
    await act(async () => { checkbox().click(); });
    const expected = { ...values, request: { trim_tail_noise: flag } };
    expect(change).toHaveBeenLastCalledWith(expected);
    await rerender(view(expected));
    expect(checkbox().checked).toBe(flag);
  }
  await rerender(view(values, false));
  expect(checkbox().disabled).toBe(true);
  await rerender(view({ ...values, request: { trim_tail_noise: 1 } }));
  expect(container.querySelector('[role="alert"]')).not.toBeNull();
  expect(change).toHaveBeenCalledTimes(3);
});

it("rejects foreign stage, release, missing target and stale card on the same backend", () => {
  const { route, pkg } = fixture();
  const resolve = () => resolveProfile([route], route, pkg, "tts");
  expect(resolveProfile([route], route, pkg, "asr")).toBeNull();
  route.runningReleaseId = "other";
  expect(resolve()).toBeNull();
  route.runningReleaseId = pkg.release_id;
  route.requestedTargetId = route.plannedTargetId = "a";
  expect(resolve()).toBeNull();
  route.targets = ["a", "b"].map(targetId => ({
    targetId, kind: "cpu", backend: "cpu", capability: "tts", state: "ready",
    reason: null, requiredBytes: 1, availableBytes: 2,
  }));
  route.revision = pkg.revision = "current";
  route.runningTargetId = pkg.targetId = "a";
  expect(resolve()).not.toBeNull();
  route.plannedTargetId = route.requestedTargetId = "b";
  expect(resolve()).toBeNull();
});

it("keeps a saved profile across refresh and reopen without enabling an unconfirmed rule", async () => {
  const { route, values } = fixture();
  const status = (row: ModelRoute) => ({ engine_capabilities: { schema: 1, routes: [row] } } as unknown as SetupStatus);
  let finish!: (value: SetupStatus) => void;
  const pending = new Promise<SetupStatus>(resolve => { finish = resolve; });
  vi.spyOn(api, "setupStatus").mockReturnValueOnce(pending)
    .mockResolvedValueOnce(status({ ...route, packages: [], release_id: null, selectable: false, reason: "missing_release" }))
    .mockResolvedValue(status(route));
  const change = vi.fn();
  const view = <I18nextProvider i18n={language}>
    <ModelSpeechProfile value={values} onChange={change} lang="en" />
  </I18nextProvider>;
  const { container, unmount } = await mount(view);
  const refresh = () => act(async () => { window.dispatchEvent(new Event(SELECTION_CHANGED)); });
  await refresh();
  await act(async () => { finish(status(route)); });
  expect(container.querySelector('option[value="profile"]')?.hasAttribute("disabled")).toBe(true);
  await refresh();
  expect(container.textContent).toContain(messages.en.modelIndexTail.unavailable);
  expect(container.querySelector("input")).toBeNull();
  await unmount();
  const reopened = await mount(view);
  const select = reopened.container.querySelector("select")!;
  expect(select.value).toBe("profile");
  expect(change).not.toHaveBeenCalled();
  await act(async () => {
    select.value = "";
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(change.mock.calls).toEqual([[]]);
});
