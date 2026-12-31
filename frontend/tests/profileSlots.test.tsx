import "./support/initialLanguage";
import { act, type ComponentProps } from "react";
import { expect, it, onTestFinished, vi } from "vitest";
import ModelRouteSettings from "../src/components/setup/ModelRouteSettings";
import { buildProfileRegistry, type ProfileModule, type ProfileProps, type ProfileStage } from "../src/lib/modelRoutes";
import i18n from "../src/lib/i18n";
import { mount } from "./support/mounted";

const path = "../components/profiles/delta_audio8.tsx";
function registration(slug: string, ...stages: ProfileStage[]): ProfileModule {
  return {
    identity: { slug, stages },
    Renderer: ({ route_id, release_id, stage, request, rules, onChange, allowed }) =>
      <button type="button" data-profile={route_id} data-release={release_id} data-stage={stage}
        data-fields={Object.keys(rules.request).join()} data-session={Object.keys(rules.session).join()} disabled={!allowed}
        onClick={() => onChange("request", "seed", request.seed === undefined ? 7 : undefined)}>
        {request.seed}
      </button>,
  };
}
const profile = registration("delta_audio8", "tts");
const registry = buildProfileRegistry({ [path]: profile });

function fixture() {
  const digest = "d".repeat(64);
  const row = { unitId: "audio8", variant: "q8", releaseId: "one", version: "1", digest,
    backend: "any", family: "audio", kind: "model", label: { en: "Audio" },
    installedReleaseId: "one", selectedReleaseId: "one", previousReleaseId: null,
    runningReleaseId: null, busy: false, held: false, restartRequired: false, reason: null,
    actions: ["hold"], downloadBytes: 0, dependencies: [] };
  const pkg = { route_id: "second", release_id: "one", generation: "g", variant: "q8",
    unitId: "audio8", installed: true, selected: false, busy: false, downloadBytes: 0,
    files: [{ fileId: "weights", bytes: 12, missing: false }] };
  const route = { route_id: pkg.route_id, model: "Audio", engine: "audio.cpp", task: "tts", mode: "streaming",
    requested_backend: "cpu", planned_backend: "cpu", backend: "cpu", selectable: true,
    running: true, usable: true, release_id: "one", generation: "g", schema: 1,
    profile_slug: "delta_audio8", profile_stage: "tts",
    profile_params: { session: { incremental_streaming: { type: "boolean" } },
      request: { seed: { type: "integer", minimum: 0, maximum: 10 },
        adapter: { type: "boolean" }, return_timestamps: { type: "boolean" } } }, packages: [pkg] };
  const first = { ...route, route_id: "first", profile_slug: "other", packages: [{ ...pkg, route_id: "first" }] };
  const status = { packages: [row], queue: { revision: 1, items: [] },
    engine_capabilities: { schema: 1, routes: [first, route] } };
  const setup = { catalogue: { digest, status: "built-in", check_status: "idle" } };
  const props = { status, setup, disabled: false, queuePanel: { current: null } } as unknown as ComponentProps<typeof ModelRouteSettings>;
  const screen = (modules?: typeof registry) => <ModelRouteSettings {...props} registry={modules} />;
  const io = vi.spyOn(globalThis, "fetch").mockImplementation(async (_, init) =>
    Response.json({ ...pkg, ...JSON.parse(String(init?.body)), selected: true }));
  onTestFinished(() => io.mockRestore());
  async function open(modules?: typeof registry) {
    const view = await mount(screen(modules));
    const choose = async (id: string) => act(async () => {
      const selector = view.container.querySelector<HTMLSelectElement>(`select[aria-label="${i18n.t("modelSettings.title")}"]`)!;
      selector.value = id;
      selector.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await choose("second");
    const control = () => view.container.querySelector<HTMLButtonElement>("[data-profile]");
    const button = (text: string) => [...view.container.querySelectorAll("button")].find(b => b.textContent === text)!;
    const apply = () => button(i18n.t("modelSettings.apply"));
    return { ...view, choose, control, button, apply };
  }
  return { route, first, pkg, props, status, screen, open, io };
}

it("uses the empty production glob without enabling a tagged route; preserves the legacy form", async () => {
  const { open, screen, route } = fixture();
  const view = await open(buildProfileRegistry({}));
  expect(view.apply().disabled).toBe(true);
  expect(view.container.textContent).toContain(i18n.t("speech.engineUnavailable"));
  expect(view.container.querySelector("input")).toBeNull();
  Object.assign(route, { profile_slug: undefined, profile_stage: undefined });
  await view.rerender(screen());
  expect(view.container.querySelector("input")).not.toBeNull();
  expect(view.apply().disabled).toBe(false);
});

it("binds only the picked route on the same backend and confirms only the permitted edits", async () => {
  const { open, io } = fixture();
  const view = await open(registry);
  expect(view.control()!.dataset).toMatchObject({ profile: "second", release: "one", stage: "tts", fields: "seed" });
  await act(async () => view.control()!.click());
  await act(async () => view.apply().click());
  await act(async () => view.button(i18n.t("common.cancel")).click());
  expect(document.activeElement).toBe(view.apply());
  expect(io).not.toHaveBeenCalled();
  await act(async () => view.apply().click());
  await act(async () => view.button(i18n.t("up08.confirm")).click());
  expect(JSON.parse(String(io.mock.calls[0][1]?.body))).toEqual({
    route_id: "second", release_id: "one", session: {}, request: { seed: 7 },
  });
  await view.choose("first");
  expect(view.control()).toBeNull();
  expect(view.apply().disabled).toBe(true);
});

it("revokes stale callbacks and confirmation on removal", async () => {
  const { open, screen, props, io } = fixture();
  let change!: ProfileProps["onChange"];
  const modules = buildProfileRegistry({ [path]: { ...profile, Renderer: p => {
    change = p.onChange;
    return <output>{p.request.seed}</output>;
  } } });
  const view = await open(modules);
  expect(change("session", "seed", 5)).toBe(false);
  expect(change("request", "return_timestamps", true)).toBe(false);
  expect(change("request", "seed", 11)).toBe(false);
  const stale = change;
  props.disabled = true;
  await view.rerender(screen(modules));
  expect(change("request", "seed", 5)).toBe(false);
  props.disabled = false;
  await view.rerender(screen(modules));
  expect(stale("request", "seed", 5)).toBe(false);
  await act(async () => { expect(change("request", "seed", 5)).toBe(true); });
  expect(view.container.querySelector("output")!.textContent).toBe("5");
  await act(async () => { expect(change("request", "seed", undefined)).toBe(true); });
  expect(view.container.querySelector("output")!.textContent).toBe("");
  await act(async () => view.apply().click());
  await view.rerender(screen(buildProfileRegistry({})));
  expect(view.container.querySelector('[role="alertdialog"]')).toBeNull();
  expect(view.apply().disabled).toBe(true);
  expect(change("request", "seed", 2)).toBe(false);
  expect(io).not.toHaveBeenCalled();
});

it.each([{ profile_stage: "asr" }, { task: "turn" }, { profile_slug: "../delta_audio8" },
  { schema: 2 }, { profile_stage: undefined }, { usable: false }, { selectable: false },
  { generation: "stale" }, { release_id: "other" }, { backend: "other" }])("rejects %o", async patch => {
  const { route, open } = fixture();
  Object.assign(route, patch);
  const view = await open(registry);
  expect(view.control()).toBeNull();
  expect(view.apply().disabled).toBe(true);
});

it("rejects ambiguous assignments, wrong paths and missing handlers", () => {
  expect(() => buildProfileRegistry({ [path]: registration("other", "tts") })).toThrow(path);
  expect(() => buildProfileRegistry({ [path]: registration("delta_audio8", "tts", "tts") })).toThrow(path);
  expect(() => buildProfileRegistry({ [path]: { ...profile, Renderer: undefined! } })).toThrow(path);
  expect(() => buildProfileRegistry({ ["../" + path]: profile })).toThrow(path);
});

it.each([
  ["asr", "offline", "asr", "", "return_timestamps"],
  ["asr", "streaming", "live", "gigaam_asr.future_context_ms", ""],
  ["turn", "streaming", "live", "", ""],
  ["diar", "offline", "asr", "", ""],
  ["clon", "batch", "tts", "", ""],
  ["vc", "batch", "vc", "", ""],
  ["ops", "batch", "ops", "", ""],
] as const)("matches %s/%s to %s without exposing unrelated fields", async (task, mode, stage, session, fields) => {
  const { route, open, pkg } = fixture();
  if (stage === "asr") pkg.selected = true;
  Object.assign(route, { task, mode, profile_stage: stage, profile_slug: "sample" });
  Object.assign(route.profile_params.session, { "gigaam_asr.future_context_ms": { type: "integer", enum: [1] } });
  const view = await open(buildProfileRegistry({ "../components/profiles/sample.tsx": registration("sample", stage) }));
  expect(view.control()!.dataset.stage).toBe(stage);
  expect(view.control()!.getAttribute("data-session")).toBe(session);
  expect(view.control()!.getAttribute("data-fields")).toBe(fields);
});

it("withdraws the slot on stale package mapping or incompatible capability schema", async () => {
  const { pkg, status, open, screen } = fixture();
  const view = await open(registry);
  expect(view.control()).not.toBeNull();
  pkg.route_id = "first";
  await view.rerender(screen(registry));
  expect(view.control()).toBeNull();
  expect(view.container.textContent).toContain(i18n.t("up08.changed"));
  pkg.route_id = "second";
  status.engine_capabilities.schema = 2;
  await view.rerender(screen(registry));
  expect(view.container.querySelector("section")).toBeNull();
});

it("requires an explicit unique duplex choice without starting audio or asking for a microphone", async () => {
  const getUserMedia = vi.fn();
  vi.stubGlobal("navigator", { mediaDevices: { getUserMedia } });
  onTestFinished(() => { vi.unstubAllGlobals(); });
  const { open, route, first, screen, io } = fixture();
  const modules = buildProfileRegistry({ "../components/profiles/haru.tsx": registration("haru", "duplex") });
  Object.assign(route, { profile_slug: "haru", profile_stage: "duplex", task: "duplex" });
  const view = await open(modules);
  expect(view.control()!.dataset.stage).toBe("duplex");
  expect(view.control()!.dataset.fields).toBe("");
  Object.assign(first, { profile_slug: "haru", profile_stage: "duplex", task: "duplex" });
  await view.rerender(screen(modules));
  expect(view.control()).toBeNull();
  Object.assign(route, { profile_stage: "live", task: "live" });
  await view.rerender(screen(modules));
  expect(view.control()).toBeNull();
  expect(view.apply().disabled).toBe(true);
  expect(getUserMedia).not.toHaveBeenCalled();
  expect(io).not.toHaveBeenCalled();
});
