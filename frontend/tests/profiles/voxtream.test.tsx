import { act, createRef, type ComponentProps } from "react";
import { expect, it, vi } from "vitest";
import { mount } from "../support/mounted";
import i18n from "../../src/lib/i18n";
import ModelRouteSettings from "../../src/components/setup/ModelRouteSettings";
import { resolveProfile, selectProfile, type Fields, type ModelRoute, type Package } from "../../src/lib/modelRoutes";

type Props = ComponentProps<typeof ModelRouteSettings>;
const route: ModelRoute = {
  route_id: "r1-" + "a".repeat(64), engine: "audio.cpp", family: "voxtream3", model: "voxtream3",
  task: "tts", mode: "streaming", profile_slug: "voxtream", profile_stage: "tts",
  requested_backend: null, planned_backend: null, backend: null, requested_device: null, actual_device: null,
  running: false, usable: false, release_id: null, generation: null, identity_reason: "missing_release",
  selectable: false, selection_reason: "missing_release", reason: "missing_release",
  profile_params: { session: {}, request: {} }, packages: [],
};
const foreign: Package = {
  route_id: route.route_id, unitId: "other", release_id: "other", generation: "g1", variant: "q8_0",
  installed: true, selected: true, busy: false, downloadBytes: 0, files: [], package: null,
};

it("mounts the unavailable slot, retries inventory and rejects a stale release after a switch", async () => {
  const loadCatalogue = vi.fn();
  const setup = { loadCatalogue } as unknown as Props["setup"];
  const queuePanel = createRef<HTMLDivElement>();
  const screen = (row: ModelRoute) => {
    const status = { engine_capabilities: { schema: 1, routes: [row] } } as unknown as Props["status"];
    return <ModelRouteSettings setup={setup} status={status} disabled={false} queuePanel={queuePanel} />;
  };
  const view = await mount(screen(route));
  const selector = view.container.querySelector<HTMLSelectElement>("select[aria-label]")!;
  const choose = async (value: string) => {
    await act(async () => {
      selector.value = value;
      selector.dispatchEvent(new Event("change", { bubbles: true }));
    });
  };
  await choose(route.route_id);
  const notice = () => view.container.querySelector("fieldset[disabled] [role=status]")?.textContent;
  expect(notice()).toContain(i18n.t("voxtream.blocked"));
  expect(notice()).toContain(i18n.t("voxtream.reference"));
  expect(notice()).toContain(i18n.t("voxtream.language"));
  const retry = Array.from(view.container.querySelectorAll("button")).find(b => b.textContent === i18n.t("url.retry"))!;
  await act(async () => retry.click());
  expect(loadCatalogue).toHaveBeenCalledOnce();
  await choose("");
  expect(notice()).toBeUndefined();
  await view.rerender(screen({ ...route, packages: [foreign], release_id: foreign.release_id }));
  expect(selector.value).toBe("");
  await choose(route.route_id);
  expect(view.container.textContent).toContain(i18n.t("speech.engineUnavailable"));
  expect(notice()).toBeUndefined();
  await view.rerender(screen({ ...route, targets: [] }));
  expect(notice()).toContain(i18n.t("voxtream.blocked"));
  await view.rerender(screen({ ...route, requestedTargetId: "t1-" + "b".repeat(64) }));
  expect(notice()).toBeUndefined();
  expect(view.container.textContent).toContain(i18n.t("speech.engineUnavailable"));
  await view.rerender(screen({ ...route, profile_stage: "asr" }));
  expect(notice()).toBeUndefined();
  await view.rerender(screen(route));
  expect(notice()).toContain(i18n.t("voxtream.blocked"));
});

it("does not admit a matching but unverified package on either card or a different stage", async () => {
  const targets = ["a", "b"].map(key => ({
    targetId: "t1-" + key.repeat(64), kind: "gpu", backend: "cuda", capability: "tts", state: "ready",
    reason: null, requiredBytes: 10, availableBytes: 20,
  }));
  for (const { targetId } of targets) {
    const pkg = { ...foreign, targetId, revision: "1" };
    const row = { ...route, targets, plannedTargetId: targetId, requestedTargetId: targetId, revision: "1",
      release_id: pkg.release_id, generation: pkg.generation, backend: "cuda", planned_backend: "cuda",
      running: true, usable: true, selectable: true, selection_reason: null, identity_reason: null,
      reason: null, packages: [pkg] };
    expect(resolveProfile([row], row, pkg, "tts")).toBeNull();
    expect(resolveProfile([row], row, pkg, "asr")).toBeNull();
    const values = { route_id: row.route_id, session: {},
      request: { guidance_scale: 1.5, speaking_rate: 0, normalize_reference: false } };
    await expect(selectProfile(row, pkg, values)).rejects.toMatchObject({ code: "missing_release" });
    const invalid: Fields[] = [{ speaking_rate: -1 }, { guidance_scale: Infinity }, { normalize_reference: 1 },
      { phonemes: "тест" }, { url: "file:" }];
    for (const request of invalid) {
      await expect(selectProfile(row, pkg, { ...values, request })).rejects.toMatchObject({ code: "invalid_parameter" });
    }
  }
});
