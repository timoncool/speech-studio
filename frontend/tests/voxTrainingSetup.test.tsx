// @vitest-environment happy-dom
import { act } from "react";
import { afterEach, expect, it, vi } from "vitest";
import ModelsSection from "../src/components/setup/ModelsSection";
import SettingsModal from "../src/components/settings/SettingsModal";
import VoiceLibrary from "../src/components/voices/VoiceLibrary";
import { WINDOW_ID, type SetupStatus } from "../src/lib/api";
import i18n from "../src/lib/i18n";
import { SETTINGS_CHANGED } from "../src/lib/mcpBridge";
import { OPEN_SETTINGS_EVENT } from "../src/lib/settingsNav";
import { useStore } from "../src/store";
import type { VoxStatus } from "../src/lib/voxTraining";
import { mount } from "./support/mounted";

vi.hoisted(() => vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
  if (url === "/settings/ui-lang" && init.method === "PUT") return new Response();
  throw new Error(url);
}));

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

function server() {
  const setup: SetupStatus = {
    components: ["tool", "base", "voxcpm2", "audio8"].map(id => ({ id, name: id, purpose: "",
      requirement: "optional", delivery: "download", size: 100, bytesOnDisk: 0, installed: false, missing: [], spaceNeeded: 100 })),
    gpu: { nvidia: false, cards: [], cuda13Ok: false, minDriver: 580, minCompute: "7.5" },
    freeBytes: 500, active: null, driverOk: true, llamaBuild: "cpu", llamaNote: null, modelsDir: "", ready: true,
    downloadPending: 0, updates: [],
  };
  const dataset = { dataset_id: "A", revision: 1, consent: true, train_count: 1, holdout_count: 0,
    clips: [{ clip_id: "first", text: "original", split: "train", enabled: true, frames: 16000, sample_rate: 16000, patches: 7, warnings: [] }] };
  const status: VoxStatus = {
    profiles: [{ profile_id: "p", label: "Profile", component_ids: ["tool", "base", "tool"], device_ids: ["d"],
      ready: false, can_train: false, can_compare: true, can_render: false, can_scale: false, can_warm_start: false, can_resume: false }],
    devices: [{ device_id: "d", available: true, kind: "cpu", label: "CPU" }], datasets: [dataset],
  };
  const posts: unknown[] = [];
  const state = { setup, status, posts, reads: 0, offline: false, catalogError: false, fail: false, provider: "local",
    delayed: null as Promise<Response> | null };
  vi.stubGlobal("fetch", async (url: string, init: RequestInit = {}) => {
    const path = new URL(url, location.href).pathname;
    if (init.method === "POST") posts.push([path, JSON.parse(String(init.body))]);
    switch (path) {
      case "/voices": return Response.json({ voices: [], broken: [] });
      case "/voices/voxcpm/datasets/A": return Response.json(dataset);
      case "/voices/voxcpm/status":
        state.reads++;
        if (new Headers(init.headers).get("x-speech-window") !== WINDOW_ID) throw new Error("window");
        if (state.offline) throw new Error("offline");
        return state.delayed ?? Response.json(status);
      case "/engine/capabilities": return Response.json({ selection: { tts_provider: state.provider } });
      case "/engines": return Response.json({ engines: [] });
      case "/engine/openrouter/settings": return Response.json({ configured: false, source: null, environment_variable: "" });
      case "/engine/openrouter/models": return Response.json({ models: [] });
      case "/setup/catalogue": return Response.json({ revision: 1, status: "current", can_rollback: false });
      case "/setup/status": return state.catalogError ? new Response("", { status: 503 }) : Response.json(setup);
      case "/setup/remove":
        Object.assign(setup.components[0], { installed: false, bytesOnDisk: 0 });
        return Response.json({ status: setup, removed: ["tool"], freedBytes: 100, errors: [] });
      case "/setup/download":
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
  expect(button(i18n.t("downloads.resume"))).toBeTruthy();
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
