import { act, createRef, type ComponentProps } from "react";
import { expect, test, vi } from "vitest";
import ProfileSlot from "../../src/components/ProfileSlot";
import ModelRouteSettings from "../../src/components/setup/ModelRouteSettings";
import i18n from "../../src/lib/i18n";
import { profileRegistry, resolveProfile, type ModelRoute } from "../../src/lib/modelRoutes";
import { mount } from "../support/mounted";

function candidate(live: boolean): ModelRoute {
  return {
    route_id: "r1-" + (live ? "a" : "b").repeat(64),
    engine: "audio.cpp", family: "confucius4_r2t2", task: "asr", mode: live ? "streaming" : "offline",
    model: live ? "confucius4_r2t2_0_6b_q6_k" : "confucius4_r2t2_q4_k_m",
    profile_slug: "confucius", profile_stage: live ? "live" : "asr",
    requested_backend: null, planned_backend: null, backend: null, requested_device: null, actual_device: null,
    release_id: null, generation: null, running: false, selectable: false, usable: false,
    reason: "missing_release", selection_reason: "missing_release", identity_reason: "missing_release",
    packages: [], profile_params: { session: {}, request: {} },
  };
}

test("settings retain the selected R2T2 mode on retry and reject a stale target", async () => {
  type Props = ComponentProps<typeof ModelRouteSettings>;
  const loadCatalogue = vi.fn();
  const setup = { catalogue: null, loadCatalogue } as unknown as Props["setup"];
  const offline = candidate(false);
  const live = candidate(true);
  const render = (row: ModelRoute) => {
    const status = { engine_capabilities: { schema: 1, routes: [offline, row] } } as unknown as Props["status"];
    return <ModelRouteSettings status={status} setup={setup} disabled={false} queuePanel={createRef()} />;
  };
  const { container, rerender } = await mount(render(live));
  const selector = container.querySelector<HTMLSelectElement>("select[aria-label]")!;
  const choose = (value: string) => act(async () => {
    selector.value = value;
    selector.dispatchEvent(new Event("change", { bubbles: true }));
  });
  await choose(offline.route_id);
  expect(container.textContent).toContain("missing_release");
  await choose("");
  expect(container.textContent).not.toContain("missing_release");
  await choose(live.route_id);
  const retry = Array.from(container.querySelectorAll("button")).find(b => b.textContent === i18n.t("url.retry"));
  await act(async () => retry!.click());
  expect(loadCatalogue).toHaveBeenCalledOnce();
  expect(selector.value).toBe(live.route_id);
  const targets = ["one", "two"].map(targetId => ({
    targetId, kind: "gpu", backend: "cuda", capability: "asr", state: "ready",
    reason: null, requiredBytes: null, availableBytes: null,
  }));
  for (const [plannedTargetId, reason] of [["two", "target_conflict"], ["absent", "target_missing"]]) {
    await rerender(render({ ...live, targets, requestedTargetId: "one", plannedTargetId,
      planned_backend: "cuda", revision: "new" }));
    expect(container.textContent).toContain(reason);
    expect(selector.value).toBe(live.route_id);
  }
});

test("the discovered renderer shows only unavailable ASR variants through ProfileSlot", async () => {
  const profile = profileRegistry("confucius")!;
  const render = (row: ModelRoute) => <ProfileSlot binding={null} allowed={false} onChange={null}
    unavailable={{ Renderer: profile.Renderer, stage: row.profile_stage!, model: row.model }}
    values={{ route_id: row.route_id, session: {}, request: {} }} />;
  const { container, rerender } = await mount(render(candidate(false)));
  expect(container.querySelector("fieldset")?.disabled).toBe(true);
  expect(container.textContent).toContain(i18n.t("modelConfucius.offline", { variant: "1.7B Q4_K_M" }));
  await rerender(render(candidate(true)));
  expect(container.textContent).toContain(i18n.t("modelConfucius.live", { variant: "0.6B Q6_K" }));
  expect(container.textContent).toContain(i18n.t("modelConfucius.missing"));
  await rerender(render({ ...candidate(true), model: "confucius4_tts" }));
  expect(container.querySelector('[role="alert"]')?.textContent).toBe(i18n.t("speech.engineUnavailable"));
});

test("a foreign package cannot bind an unavailable route", () => {
  const row = candidate(false);
  const pkg = { unitId: row.model, release_id: "foreign", route_id: row.route_id, variant: "q4_k_m",
    generation: "old", installed: true, selected: true, busy: false, downloadBytes: 0, files: [], package: null };
  row.packages.push(pkg);
  expect(resolveProfile([row], row, pkg, "asr")).toBeNull();
  expect(resolveProfile([row], row, pkg, "live")).toBeNull();
});
