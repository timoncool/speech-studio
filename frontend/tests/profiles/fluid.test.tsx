import { act, createRef, type ComponentProps } from "react";
import { expect, test, vi } from "vitest";
import ModelRouteSettings from "../../src/components/setup/ModelRouteSettings";
import i18n from "../../src/lib/i18n";
import { resolveProfile, selectProfile, type ModelRoute, type Package } from "../../src/lib/modelRoutes";
import { mount } from "../support/mounted";

function route(clean: boolean, live = false): ModelRoute {
  return {
    route_id: "r1-" + (live ? "c" : clean ? "b" : "a").repeat(64),
    engine: "audio.cpp", family: "fluid_speech", task: "asr", mode: live ? "streaming" : "offline",
    model: clean ? "fluid_speech_pro_clean_q8_0" : "fluid_speech_pro_q8_0",
    profile_slug: "fluid", profile_stage: live ? "live" : "asr",
    release_id: null, generation: null, packages: [], selectable: false, running: false, usable: false,
    reason: "missing_release", identity_reason: "missing_release", selection_reason: "missing_release",
    requested_backend: null, planned_backend: null, backend: null, requested_device: null, actual_device: null,
    profile_params: { session: {}, request: {} },
  };
}

async function settings(routes: ModelRoute[]) {
  type Props = ComponentProps<typeof ModelRouteSettings>;
  const loadCatalogue = vi.fn();
  const setup = { loadCatalogue, catalogue: null, error: null } as unknown as Props["setup"];
  const render = (rows: ModelRoute[]) => {
    const status = { engine_capabilities: { schema: 1, routes: rows } } as unknown as Props["status"];
    return <ModelRouteSettings status={status} setup={setup} disabled={false} queuePanel={createRef()} />;
  };
  const { container, rerender } = await mount(render(routes));
  const selector = container.querySelector<HTMLSelectElement>("select[aria-label]")!;
  const pick = (value: string) => act(async () => {
    selector.value = value;
    selector.dispatchEvent(new Event("change", { bubbles: true }));
  });
  return { container, pick, loadCatalogue, update: (rows: ModelRoute[]) => rerender(render(rows)) };
}

test("separate Fluid packages and live diagnostics, deselection and retry", async () => {
  const rows = [route(false), route(true), route(true, true)];
  const { container, pick, loadCatalogue } = await settings(rows);
  await pick(rows[0].route_id);
  expect(container.textContent).toContain(i18n.t("modelFluid.verbatim"));
  expect(container.textContent).toContain(i18n.t("modelFluid.offline"));
  await pick(rows[1].route_id);
  expect(container.textContent).toContain(i18n.t("modelFluid.clean"));
  expect(container.textContent).not.toContain(i18n.t("modelFluid.verbatim"));
  expect(container.querySelector("fieldset")?.disabled).toBe(true);
  await pick("");
  expect(container.textContent).not.toContain(i18n.t("modelFluid.clean"));
  await pick(rows[2].route_id);
  const retry = Array.from(container.querySelectorAll("button")).find(b => b.textContent === i18n.t("url.retry"));
  await act(async () => retry!.click());
  expect(loadCatalogue).toHaveBeenCalledOnce();
  expect(container.textContent).toContain(i18n.t("modelFluid.live"));
  expect(container.textContent).toContain("missing_release");
});

test("a changed target or stage cannot reuse the previous profile", async () => {
  const targets = ["first", "second"].map(targetId => ({ targetId, kind: "gpu", capability: "asr",
    backend: "cuda", state: "ready", reason: null, requiredBytes: null, availableBytes: null }));
  const row = { ...route(true), targets, requestedTargetId: "first", plannedTargetId: "first",
    planned_backend: "cuda", revision: "one" };
  const { container, pick, update } = await settings([row]);
  await pick(row.route_id);
  expect(container.textContent).toContain(i18n.t("modelFluid.clean"));
  for (const patch of [{ plannedTargetId: "second" }, { plannedTargetId: "absent" },
    { mode: "streaming" }, { release_id: "foreign" }]) {
    await update([{ ...row, ...patch }]);
    expect(container.textContent).not.toContain(i18n.t("modelFluid.clean"));
  }
  await update([row]);
  expect(container.textContent).toContain(i18n.t("modelFluid.clean"));
});

test("reject an unverified package before engine selection", async () => {
  const pkg: Package = { unitId: "fluid_speech_pro_q8_0", release_id: "foreign", variant: "q8_0",
    generation: "old", installed: true, selected: true, busy: false, downloadBytes: 0, files: [], package: null };
  const row = { ...route(true), packages: [pkg], selectable: true, running: true, usable: true };
  expect(resolveProfile([row], row, pkg, "asr")).toBeNull();
  await expect(selectProfile(row, pkg, { route_id: row.route_id, session: {}, request: { clean: true } }))
    .rejects.toMatchObject({ code: "missing_release" });
});
