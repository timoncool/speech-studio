// @vitest-environment happy-dom
import { act } from "react";
import { afterEach, expect, it, vi } from "vitest";
import ModelsSection from "../src/components/setup/ModelsSection";
import SettingsModal from "../src/components/settings/SettingsModal";
import VoiceLibrary from "../src/components/voices/VoiceLibrary";
import VoxTrainingRecipe from "../src/components/voices/VoxTrainingRecipe";
import { WINDOW_ID, type SetupStatus } from "../src/lib/api";
import i18n from "../src/lib/i18n";
import { SETTINGS_CHANGED } from "../src/lib/mcpBridge";
import { OPEN_SETTINGS_EVENT } from "../src/lib/settingsNav";
import { useStore } from "../src/store";
import type { VoxStatus } from "../src/lib/voxTraining";
import type { Release } from "../src/lib/componentUpdates";
import { trainingSnapshot, voxTrainingSetup } from "../src/lib/voxTrainingSetup";
import { mount } from "./support/mounted";

vi.hoisted(() => vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
  if (url === "/settings/ui-lang" && init.method === "PUT") return new Response();
  throw new Error(url);
}));

const initialOverlay = useStore.getState().overlay;
afterEach(async () => {
  await act(async () => useStore.getState().setOverlay(initialOverlay));
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

const coordinate = { unitId: "voxcpm-runner", releaseId: "v1", variant: "cuda13-sm89" };
const model = "voxcpm2-training-q8";
const runner: Release = { ...coordinate, kind: "trainer", family: "tools", backend: "cuda13", version: "1",
  label: { en: "voxr" }, digest: "a".repeat(64), installedReleaseId: "v1", selectedReleaseId: "v1",
  selected: coordinate, previousReleaseId: null, runningReleaseId: null, running: [], previous: null,
  held: true, busy: false, restartRequired: false, reason: null, downloadBytes: 200, dependencies: [], actions: ["unhold"] };
const pin = { unitId: model, releaseId: "c4e9349121809f40e16d9d1a7e254eff5aa7b2b5", variant: "q8_0" };
const weights: Release = { ...runner, ...pin, kind: "model", family: "tts", backend: "cpu", label: { en: model },
  selected: pin, selectedReleaseId: pin.releaseId, installedReleaseId: pin.releaseId, held: false, actions: ["hold"] };

function server() {
  const setup: SetupStatus = {
    components: ["tool", "base", "voxcpm2", "audio8"].map(id => ({ id, name: id, purpose: "",
      requirement: "optional", delivery: "download", size: 100, bytesOnDisk: 0, installed: false, missing: [], spaceNeeded: 100 })),
    gpu: { nvidia: false, cards: [], cuda13Ok: false, minDriver: 580, minCompute: "7.5" },
    freeBytes: 500, active: null, driverOk: true, llamaBuild: "cpu", llamaNote: null, modelsDir: "", ready: true,
    downloadPending: 0, updates: [],
  };
  const dataset = { dataset_id: "A", revision: 1, consent: true, train_count: 1, holdout_count: 0,
    clips: [{ clip_id: "first", text: "original", split: "train" as const, enabled: true, frames: 16000, sample_rate: 16000, patches: 7, warnings: [] }] };
  const status: VoxStatus = {
    profiles: [{ profile_id: "p", label: "Profile", component_ids: ["tool", "base", "tool"], device_ids: ["d"],
      ready: false, can_train: false, can_compare: true, can_render: false, can_scale: false, can_warm_start: false, can_resume: false }],
    devices: [{ device_id: "d", available: true, kind: "cpu", label: "CPU" }], datasets: [dataset],
  };
  const posts: unknown[] = [];
  const state = { setup, status, dataset, posts, reads: 0, offline: false, catalogError: false, fail: false, provider: "local",
    delayed: null as Promise<Response> | null };
  vi.stubGlobal("fetch", async (url: string, init: RequestInit = {}) => {
    const path = new URL(url, location.href).pathname;
    if (init.method === "POST") posts.push([path, JSON.parse(String(init.body))]);
    switch (path) {
      case "/voices": return Response.json({ voices: [], broken: [] });
      case "/voices/voxcpm/datasets/A": return Response.json(dataset);
      case "/voices/voxcpm/runs": return Response.json({ runs: [] });
      case "/voices/voxcpm/adapters": return Response.json({ adapters: [] });
      case "/voices/voxcpm/status":
        state.reads++;
        if (new Headers(init.headers).get("x-speech-window") !== WINDOW_ID) throw new Error("window");
        if (state.offline) throw new Error("offline");
        return state.delayed ?? Response.json(status);
      case "/engine/capabilities": return Response.json({ selection: { tts_provider: state.provider } });
      case "/engines": return Response.json({ engines: [] });
      case "/engine/openrouter/settings": return Response.json({ configured: false, source: null, environment_variable: "" });
      case "/engine/openrouter/models": return Response.json({ models: [] });
      case "/setup/catalogue": return Response.json({ revision: 1, status: "current", can_rollback: false,
        ...("packages" in setup && { digest: runner.digest, check_status: "idle" }) });
      case "/setup/status": return state.catalogError ? new Response("", { status: 503 }) : Response.json(setup);
      case "/setup/remove":
        Object.assign(setup.components[0], { installed: false, bytesOnDisk: 0 });
        return Response.json({ status: setup, removed: ["tool"], freedBytes: 100, errors: [] });
      case "/setup/download":
        if (JSON.parse(String(init.body)).package) {
          const request = JSON.parse(String(init.body)).package;
          Object.assign(setup, { packages: request.unitId === model ? [runner, weights] : [runner] });
          return Response.json({ status: setup });
        }
        if (state.fail) return Response.json({ code: "busy", detail: "busy" }, { status: 409 });
        setup.active = { id: "job", ids: JSON.parse(String(init.body)).ids, status: "downloading", phase: "verify",
          downloaded: 50, total: 100, speedBps: 0, waitingS: 0, startedAt: 1, updatedAt: 1, parts: [{ id: "tool", done: 50, total: 100 }] };
        return Response.json({ download: setup.active });
      case "/setup/cancel":
        setup.active!.status = "paused";
        return Response.json({ paused: true });
      default: throw new Error(path);
    }
  });
  return state;
}

const row = (id: string) => document.querySelector<HTMLElement>(`[data-model="${id}"]`)!;
const dialog = () => document.querySelector<HTMLElement>('[role="alertdialog"]')!;
const reload = () => act(async () => { window.dispatchEvent(new Event(SETTINGS_CHANGED)); });
const button = (label: string, root: Element = document.body) => Array.from(root.querySelectorAll("button"))
  .find(b => b.textContent === label || b.getAttribute("aria-label") === label)!;
async function click(label: string, root?: Element) {
  const control = button(label, root);
  expect(control?.disabled, label).toBe(false);
  await act(async () => control.click());
}
const download = () => i18n.t("setup.downloadOne");

function signed() {
  const s = server();
  Object.assign(s.status.profiles[0], { profile_id: model, component_ids: [coordinate.unitId, model],
    ready: true, can_train: true, reason: null });
  Object.assign(s.setup.components[1], { id: model, name: model, installed: true });
  Object.assign(s.setup, { packages: [runner] });
  return s;
}

it("opens the actual trainer package from the library and refreshes readiness after selection", async () => {
  const s = signed();
  Object.assign(s.setup, { packages: [{ ...runner, selected: null, selectedReleaseId: null, held: false, actions: ["select"] }] });
  await mount(<VoiceLibrary onClose={vi.fn()} />);
  await click(i18n.t("voxdata.title"));
  expect(document.body.textContent).toContain(i18n.t("voxsetup.noCompare"));
  const dispatch = vi.spyOn(window, "dispatchEvent");
  await click(i18n.t("voxsetup.open", { name: coordinate.unitId }));
  const target = dispatch.mock.calls.find(([event]) => event.type === OPEN_SETTINGS_EVENT)?.[0] as CustomEvent<string>;
  expect(target.detail).toBe("models:voxcpm-runner");
  await act(async () => useStore.getState().setOverlay("settings"));
  const modal = await mount(<SettingsModal target={target.detail} request={1} onClose={vi.fn()}
    panes={{ models: <ModelsSection />, cloud: null, network: null }} />);
  const article = row(coordinate.unitId);
  expect(article.tagName).toBe("ARTICLE");
  expect(article.contains(document.activeElement)).toBe(true);
  expect(document.querySelectorAll('[data-model="voxcpm-runner"]')).toHaveLength(1);
  expect(row(model)).toBeTruthy();
  expect(button(download(), article)).toBeUndefined();
  const reads = s.reads;
  await click(i18n.t("up08.select"), article);
  await click(i18n.t("up08.confirm"), article);
  expect(s.posts).toEqual([["/setup/download", { package: { ...coordinate, digest: runner.digest, action: "select", offline: false } }]]);
  expect(s.reads).toBeGreaterThan(reads);
  expect(modal.container.textContent).toContain(i18n.t("voxsetup.ready"));
  await modal.unmount();
  await act(async () => useStore.getState().setOverlay("library"));
});

it("opens and selects signed weights without downloading the classic model", async () => {
  const s = signed();
  s.setup.components[1].installed = false;
  Object.assign(s.setup, { packages: [runner, { ...weights, selected: null, selectedReleaseId: null, actions: ["select"] }] });
  await mount(<VoiceLibrary onClose={vi.fn()} />);
  await click(i18n.t("voxdata.title"));
  const dispatch = vi.spyOn(window, "dispatchEvent");
  await click(i18n.t("voxsetup.open", { name: model }));
  const target = dispatch.mock.calls.find(([event]) => event.type === OPEN_SETTINGS_EVENT)?.[0] as CustomEvent<string>;
  expect(target.detail).toBe("models:" + model);
  await act(async () => useStore.getState().setOverlay("settings"));
  const modal = await mount(<SettingsModal target={target.detail} request={1} onClose={vi.fn()}
    panes={{ models: <ModelsSection />, cloud: null, network: null }} />);
  expect(row(model).tagName).toBe("ARTICLE");
  expect(row(model).contains(document.activeElement)).toBe(true);
  expect(document.querySelectorAll(`[data-model="${model}"]`)).toHaveLength(1);
  expect(modal.container.textContent).not.toContain(i18n.t("voxsetup.ready"));
  const reads = s.reads;
  await click(i18n.t("up08.select"), row(model));
  await click(i18n.t("up08.confirm"), row(model));
  expect(s.posts).toEqual([["/setup/download", { package: { ...pin, digest: weights.digest, action: "select", offline: false } }]]);
  expect(s.reads).toBeGreaterThan(reads);
  expect(modal.container.textContent).toContain(i18n.t("voxsetup.ready"));
  expect(document.querySelectorAll(`[data-model="${model}"]`)).toHaveLength(1);
  await modal.unmount();
  await act(async () => useStore.getState().setOverlay("library"));
});

it("uses local weights only when no signed generation is selected", () => {
  const { status, setup } = signed();
  const available = () => voxTrainingSetup(status, setup).availability[0];
  const ready = { canTrain: true, canCompare: true };
  const blocked = { canTrain: false, canCompare: false };
  for (const installedReleaseId of [null, pin.releaseId]) {
    Object.assign(setup, { packages: [runner, { ...weights, installedReleaseId, selected: null, selectedReleaseId: null }] });
    expect(available()).toMatchObject(ready);
    setup.components[1].installed = false;
    expect(available()).toMatchObject(blocked);
    setup.components[1].installed = true;
  }
  Object.assign(setup, { packages: [runner, weights] });
  const snapshot = trainingSnapshot(status, setup);
  for (const change of [
    { damaged: true, installedReleaseId: null }, { busy: true }, { restartRequired: true }, { reason: "abi_mismatch" },
    { selected: undefined }, { selected: coordinate, selectedReleaseId: null }, { installedReleaseId: "other" },
    { digest: "b".repeat(64) }, { family: "audio" }, { kind: "tool" }, { backend: "cuda13" },
    { variant: "q4", selected: { ...pin, variant: "q4" } },
    { releaseId: "other", selected: { ...pin, releaseId: "other" }, selectedReleaseId: "other", installedReleaseId: "other" },
  ]) {
    Object.assign(setup, { packages: [runner, { ...weights, ...change }] });
    expect(available()).toMatchObject(blocked);
    expect(trainingSnapshot(status, setup)).not.toBe(snapshot);
  }
  Object.assign(setup, { packages: [runner, weights] });
  setup.components.splice(1, 1);
  expect(available()).toMatchObject(ready);
  status.profiles[0].reason = "blocked_upstream_release";
  expect(available()).toMatchObject(blocked);
  status.profiles[0].reason = "render_unavailable";
  expect(available()).toMatchObject(ready);
  status.devices.push({ ...status.devices[0], available: false });
  expect(available()).toMatchObject(blocked);
});

it("requires the exact active trainer and model, not the newest offer or synthesis model", () => {
  const { status, setup } = signed();
  const available = () => voxTrainingSetup(status, setup).availability[0];
  const newer = { ...runner, releaseId: "v2", installedReleaseId: null };
  Object.assign(setup, { packages: [runner, newer] });
  expect(available()).toMatchObject({ canTrain: true, canCompare: true });
  const snapshot = trainingSnapshot(status, setup);
  for (const packages of [
    [runner, runner], [runner, { ...newer, digest: "b".repeat(64) }], [{ ...runner, busy: true }],
    [{ ...runner, restartRequired: true }], [{ ...runner, damaged: true, installedReleaseId: null }],
    [{ ...runner, selected: undefined }], [{ ...runner, selected: { ...coordinate, variant: "cpu" } }],
    [{ ...runner, unitId: "foreign" }], [{ ...runner, reason: "abi_mismatch" }],
    [runner, { ...newer, installedReleaseId: "v2", selectedReleaseId: "v2", selected: { ...coordinate, releaseId: "v2" } }],
  ]) {
    Object.assign(setup, { packages });
    expect(available()).toMatchObject({ canTrain: false, canCompare: false });
    expect(trainingSnapshot(status, setup)).not.toBe(snapshot);
  }
  Object.assign(setup, { packages: [runner] });
  status.profiles[0].profile_id = "foreign";
  expect(available()).toMatchObject({ canTrain: false, canCompare: false });
  status.profiles[0].profile_id = model;
  status.profiles[0].ready = false;
  expect(available()).toMatchObject({ canTrain: false, canCompare: false });
  status.profiles[0].ready = true;
  setup.components[1].installed = false;
  setup.components[2].installed = true;
  expect(available()).toMatchObject({ canTrain: false, canCompare: false });
});

it("blocks start if a trainer begins waiting for restart after review", async () => {
  const s = signed();
  const refresh = vi.fn();
  await mount(<VoxTrainingRecipe set={s.dataset} status={s.status} setup={s.setup} source={null}
    blocked={false} visible onBusy={vi.fn()} onStarted={vi.fn()} refresh={refresh} />);
  const selects = document.querySelectorAll("fieldset select");
  for (const [index, value] of [model, "d"].entries()) {
    await act(async () => {
      const select = selects[index] as HTMLSelectElement;
      select.value = value;
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });
  }
  await click(i18n.t("voxrun.review"));
  Object.assign(s.setup, { packages: [{ ...runner, restartRequired: true }] });
  await click(i18n.t("voxrun.start"));
  expect(refresh).toHaveBeenCalledOnce();
  expect(s.posts).toEqual([]);
  expect(button(i18n.t("voxrun.review")).disabled).toBe(true);
});

it("choice", async () => {
  const s = server();
  s.status.profiles.push({ ...s.status.profiles[0], profile_id: "other", component_ids: ["tool", "audio8", "voxcpm2"] });
  await mount(<ModelsSection />);
  for (const id of ["tool", "base", "audio8", "voxcpm2"]) expect(document.querySelectorAll(`[data-model="${id}"]`)).toHaveLength(1);
  await click(download(), row("tool"));
  await click(i18n.t("common.cancel"), dialog());
  expect(s.posts).toEqual([]);
  for (const id of ["tool", "base"]) {
    await click(download(), row(id));
    await click(download(), dialog());
    expect(s.posts.at(-1)).toEqual(["/setup/download", { ids: [id] }]);
    s.setup.active!.status = "completed";
    await reload();
  }
  expect(s.posts).toHaveLength(2);
});

it("pause", async () => {
  const s = server();
  await mount(<ModelsSection />);
  await click(download(), row("tool"));
  await click(download(), dialog());
  expect(document.body.textContent).toContain(i18n.t("downloads.phaseVerify"));
  expect(row("tool").textContent).toContain("50%");
  await click(i18n.t("downloads.pause"));
  await click(i18n.t("downloads.resume"));
  expect(s.posts).toEqual([["/setup/download", { ids: ["tool"] }], ["/setup/cancel", {}], ["/setup/download", { ids: ["tool"] }]]);
  s.setup.active!.phase = "extract";
  await reload();
  expect(document.body.textContent).toContain(i18n.t("downloads.phaseExtract"));
  s.setup.active!.status = "failed";
  await reload();
  const queue = document.querySelector(`section[aria-label="${i18n.t("queue84.title")}"]`)!;
  expect(button(i18n.t("url.retry"), queue).disabled).toBe(false);
});

it("stale", async () => {
  const s = server();
  await mount(<ModelsSection />);
  await click(download(), row("tool"));
  s.setup.active = { id: "other", ids: ["base"], status: "downloading", phase: "download",
    downloaded: 0, total: 1, speedBps: 0, waitingS: 0, startedAt: 1, updatedAt: 1, parts: [] };
  await click(download(), dialog());
  expect(s.posts).toEqual([]);
  s.setup.active = null;
  await reload();
  await click(download(), row("tool"));
  s.status.profiles[0].component_ids = ["base"];
  await click(download(), dialog());
  expect(s.posts).toEqual([]);
  s.setup.freeBytes = 0;
  await reload();
  await click(download(), row("base"));
  expect(button(download(), dialog()).disabled).toBe(true);
});

it("recovery", async () => {
  const s = server();
  s.offline = true;
  await mount(<ModelsSection />);
  expect(document.body.textContent).toContain(i18n.t("voxsetup.error"));
  expect(row("audio8")).toBeTruthy();
  s.offline = false;
  await click(i18n.t("voxsetup.title") + " · " + i18n.t("url.retry"));
  s.fail = true;
  await click(download(), row("tool"));
  await click(download(), dialog());
  expect(document.body.textContent).toContain(i18n.t("downloads.errBusy"));
  s.fail = false;
  await click(download(), row("tool"));
  await click(download(), dialog());
  expect(s.posts).toHaveLength(2);
  s.setup.active = null;
  s.catalogError = true;
  await reload();
  expect(row("tool")).toBeNull();
  s.catalogError = false;
  await click(i18n.t("url.retry"));
  expect(row("tool")).toBeTruthy();
});

it("inventory", async () => {
  const s = server();
  s.provider = "openrouter";
  s.status.profiles[0].component_ids.push("missing");
  s.setup.components[1].delivery = "external";
  Object.assign(s.setup.components[0], { installed: true, bytesOnDisk: 100 });
  s.setup.updates.push({ id: "tool", name: "tool", reason: "old" });
  await mount(<ModelsSection />);
  expect(document.body.textContent).toContain(i18n.t("voxsetup.version"));
  expect(row("missing")).toBeNull();
  expect(button(download(), row("base"))).toBeUndefined();
  const reads = s.reads;
  await click(i18n.t("downloads.remove"), row("tool"));
  await click(i18n.t("downloads.remove"), dialog());
  expect(s.reads).toBeGreaterThan(reads);
  await click(download(), row("tool"));
  await click(download(), dialog());
  expect(s.posts).toEqual([["/setup/remove", { ids: ["tool"] }], ["/setup/download", { ids: ["tool"] }]]);
});

it("race", async () => {
  const s = server();
  let finish!: (response: Response) => void;
  s.delayed = new Promise(resolve => { finish = resolve; });
  await mount(<ModelsSection focus="base" />);
  expect(row("base")).toBeNull();
  const old = Response.json(s.status);
  s.delayed = null;
  s.status.profiles[0].component_ids = ["base"];
  Object.assign(s.status.profiles[0], { ready: true, can_train: true });
  s.setup.components[1].installed = true;
  s.status.devices[0].available = false;
  await reload();
  await act(async () => finish(old));
  expect(row("tool")).toBeNull();
  expect(document.activeElement).toBe(row("base"));
  expect(document.body.textContent).toContain(i18n.t("voxsetup.device"));
  s.status.devices[0].available = true;
  await reload();
  expect(document.body.textContent).toContain(i18n.t("voxsetup.ready"));
  s.status.profiles = [];
  await reload();
  expect(document.body.textContent).toContain(i18n.t("voxsetup.absent"));
  expect(s.posts).toEqual([]);
});

it("return", async () => {
  const s = server();
  s.status.profiles[0].component_ids.push('bad"]');
  const close = vi.fn();
  const view = await mount(<VoiceLibrary onClose={close} />);
  await click(i18n.t("voxdata.title"));
  expect(document.body.textContent).toContain(i18n.t("voxsetup.compare"));
  expect(button(i18n.t("voxsetup.open", { name: 'bad"]' }))).toBeUndefined();
  await click(i18n.t("voxdata.version", { id: "A", n: "1" }));
  const editor = view.container.querySelector("textarea")!;
  expect(editor.value).toBe("original");
  const dispatch = vi.spyOn(window, "dispatchEvent");
  await click(i18n.t("voxsetup.open", { name: "tool" }));
  const target = dispatch.mock.calls.find(([event]) => event.type === OPEN_SETTINGS_EVENT)?.[0] as CustomEvent<string>;
  expect(target.detail).toBe("models:tool");
  await act(async () => useStore.getState().setOverlay("settings"));
  const modal = await mount(<SettingsModal target={target.detail} request={1} onClose={vi.fn()}
    panes={{ models: <ModelsSection />, cloud: null, network: null }} />);
  expect(row("tool").contains(document.activeElement)).toBe(true);
  const reads = s.reads;
  await modal.unmount();
  await act(async () => useStore.getState().setOverlay("library"));
  expect(s.reads).toBeGreaterThan(reads);
  expect(view.container.querySelector("textarea")).toBe(editor);
  expect(editor.value).toBe("original");
  expect(close).not.toHaveBeenCalled();
  expect(s.posts).toEqual([]);
});
