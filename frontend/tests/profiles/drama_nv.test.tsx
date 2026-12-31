import { act, createRef, type ComponentProps } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { mount } from "../support/mounted";
import i18n from "../../src/lib/i18n";
import ModelRouteSettings from "../../src/components/setup/ModelRouteSettings";
import ModelSpeechProfile from "../../src/components/speech/ModelSpeechProfile";
import { api, SELECTION_CHANGED, type SetupStatus } from "../../src/lib/api";
import { resolveProfile, selectProfile, type ModelRoute, type Package } from "../../src/lib/modelRoutes";

vi.hoisted(() => vi.stubGlobal("fetch", vi.fn(async () => Response.json({ ok: true }))));
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const route_id = "r1-" + "b".repeat(64);
const route: ModelRoute = {
  route_id, model: "fish_drama3_ru_en_nvfp4", family: "fish_drama3", engine: "audio.cpp",
  task: "tts", mode: "offline", profile_stage: "tts", profile_slug: "drama_nv",
  requested_backend: null, planned_backend: null, backend: null, requested_device: null, actual_device: null,
  release_id: null, runningReleaseId: null, generation: null, identity_reason: "missing_release",
  running: false, usable: false, selectable: false, selection_reason: "missing_release",
  reason: "missing_release", runningReason: "missing_release", packageReason: "missing_release",
  packages: [], profile_params: { session: {}, request: {} },
};

function status(row: ModelRoute) {
  return { engine_capabilities: { schema: 1, routes: [row] } } as unknown as SetupStatus;
}

it("inspects the unavailable slot, switches away and retries without selecting a package", async () => {
  const loadCatalogue = vi.fn();
  const setup = { loadCatalogue } as unknown as ComponentProps<typeof ModelRouteSettings>["setup"];
  const queuePanel = createRef<HTMLDivElement>();
  const render = (row: ModelRoute) => <ModelRouteSettings setup={setup} status={status(row)}
    queuePanel={queuePanel} disabled={false} />;
  const view = await mount(render(route));
  const picker = view.container.querySelector<HTMLSelectElement>("select[aria-label]")!;
  const choose = (value: string) => act(async () => {
    picker.value = value;
    picker.dispatchEvent(new Event("change", { bubbles: true }));
  });
  await choose(route_id);
  expect(picker.value).toBe(route_id);
  expect(view.container.querySelector("fieldset:disabled [role=status]")?.textContent).toContain("NVFP4");
  expect(view.container.textContent).toContain("missing_release");
  await choose("");
  expect(view.container.querySelector("fieldset")).toBeNull();
  await choose(route_id);
  const retry = [...view.container.querySelectorAll("button")].find(b => b.textContent === i18n.t("url.retry"))!;
  await act(async () => retry.click());
  expect(loadCatalogue).toHaveBeenCalledOnce();
  expect(picker.value).toBe(route_id);
  for (const change of [{ profile_stage: "asr" as const }, { release_id: "foreign" }, { plannedTargetId: "other" }]) {
    await view.rerender(render({ ...route, ...change }));
    expect(view.container.querySelector("fieldset")).toBeNull();
  }
});

it("never sends an unverified release or a same-backend target to engine/select", async () => {
  const send = vi.fn();
  vi.stubGlobal("fetch", send);
  const targets = ["one", "two"].map(targetId => ({ targetId, kind: "gpu", backend: "cuda",
    capability: "cuda", state: "ready", reason: null, requiredBytes: 2, availableBytes: 1 }));
  for (const { targetId } of targets) {
    const pkg: Package = { route_id, targetId, unitId: route.model, variant: "nvfp4", release_id: "foreign",
      generation: "g", selected: true, busy: false, installed: true, files: [], package: null, downloadBytes: 0 };
    const row = { ...route, targets, requestedTargetId: targetId, plannedTargetId: targetId, packages: [pkg] };
    expect(resolveProfile([row], row, pkg, "tts")).toBeNull();
    await expect(selectProfile(row, pkg, { route_id, session: {}, request: {} })).rejects.toMatchObject({ code: "missing_release" });
  }
  expect(send).not.toHaveBeenCalled();
});

it("ignores an old setup response after switching and allows returning to the built-in mode", async () => {
  let finish!: (value: SetupStatus) => void;
  const old = new Promise<SetupStatus>(resolve => { finish = resolve; });
  vi.spyOn(api, "setupStatus").mockReturnValueOnce(old).mockResolvedValue(status(route));
  const save = vi.fn();
  const value = { route_id, session: {}, request: {} };
  const view = await mount(<ModelSpeechProfile value={value} onChange={save} lang="ru" />);
  await act(async () => { window.dispatchEvent(new Event(SELECTION_CHANGED)); });
  await act(async () => { finish(status({ ...route, route_id: "other" })); });
  const picker = view.container.querySelector("select")!;
  expect(picker.value).toBe("profile");
  expect(picker.selectedOptions[0].disabled).toBe(true);
  expect(save).not.toHaveBeenCalled();
  await act(async () => {
    picker.value = "";
    picker.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(save).toHaveBeenCalledWith();
});
