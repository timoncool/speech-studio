// @vitest-environment happy-dom
import { act, createElement, Profiler } from "react";
import { afterEach, expect, it, vi } from "vitest";
import ModelsSection from "../src/components/setup/ModelsSection";
import EngineSelect from "../src/components/speech/EngineSelect";
import type { SetupComponent, SetupStatus, VoiceEntry, VoiceListing } from "../src/lib/api";
import { refreshEngines } from "../src/lib/engines";
import i18n, { LANGS } from "../src/lib/i18n";
import { SETTINGS_CHANGED } from "../src/lib/mcpBridge";
import { MAT3, type EngineCaps } from "../src/lib/speech";
import { mount } from "./support/mounted";

vi.hoisted(() => {
  vi.stubGlobal("fetch", async (input: string, init: RequestInit) => {
    if (input === "/settings/ui-lang" && init.method === "PUT") return Response.json({});
    throw new Error(input);
  });
});

const initialLanguage = i18n.language;
const id = "voxcpm2";
const digest = "a".repeat(64);
const selector = '[data-model="voxcpm2"]';
const vox: EngineCaps = {
  id, name: "VoxCPM2", languages: ["en"], params: [], seed_modes: [], tag_format: "",
  tags: [], sentence_tags: [], glued_tags: [], direction: false, direction_presets_only: false,
  clone: "ref_text", continuation: false, streaming: false, deterministic_seed: false, max_chars: 200,
  reads: { stress: false, yo: false, phonemes: false, accent: false }, presets: [],
  needs_voice: true, ref_text_required: false, ref_max_secs: null, unavailable: null,
};
const higgs = { ...vox, id: "higgs", name: "Higgs Audio v3" };

function voice(name: string, transcript: string | null): VoiceEntry {
  return {
    name, transcript, audio: name + ".wav", size: 1024, photo: null, original: false,
    card: {
      gender: "", age: "", lang: "en", tags: [], source: "manual", consent: "own", favorite: false,
      kind: "clone", transcript_auto: false, cleaned: false, variant_of: "", variant: "", license: "", rotate: false,
    },
  };
}

const unexpected: string[] = [];
afterEach(async () => {
  await act(async () => { await i18n.changeLanguage(initialLanguage); });
  vi.unstubAllGlobals();
  expect(unexpected.splice(0)).toEqual([]);
});

function server() {
  refreshEngines();
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const component: SetupComponent = {
    id, name: vox.name, installed: false, delivery: "download", requirement: "optional", purpose: "",
    size: 1024, spaceNeeded: 1024, bytesOnDisk: 0, missing: ["voxcpm2.gguf"],
  };
  const others = ["higgs-q6_k", "audio8", "supertonic3", "drama3"].map(id => ({
    ...component, id, name: id, installed: true, missing: [], spaceNeeded: 0, bytesOnDisk: 1024,
  }));
  const status: SetupStatus = {
    components: [...others, component], ready: true, updates: [], downloadPending: 0,
    driverOk: true, llamaBuild: "cpu", llamaNote: null, modelsDir: "C:\\Models", freeBytes: 4096, active: null,
    gpu: { nvidia: false, cards: [], cuda13Ok: false, minDriver: 580, minCompute: "7.5", reason: "no_nvidia" },
  };
  const state = {
    component, status, engines: [higgs, vox], reads: 0, statusReads: 0, statusError: "",
    pending: null as Promise<Response> | null,
    writes: [] as { route: string; body: unknown }[],
    voices: [] as VoiceEntry[], listings: [] as VoiceListing[],
    install() {
      Object.assign(component, { installed: true, missing: [], spaceNeeded: 0, bytesOnDisk: component.size });
    },
  };
  vi.stubGlobal("fetch", async (input: string, init: RequestInit = {}) => {
    const method = init.method ?? "GET";
    const route = method + " " + new URL(input, location.href).pathname;
    if (route === "PUT /settings/ui-lang") return Response.json({});
    if (method !== "GET") state.writes.push({ route, body: JSON.parse(String(init.body)) });
    switch (route) {
      case "GET /setup/storage":
        return Response.json({ path: status.modelsDir, default_path: status.modelsDir, moved: false,
          job: { running: false, copied_bytes: 0, total_bytes: 0, error: null } });
      case "GET /setup/status":
        state.statusReads++;
        if (state.statusError) return new Response(state.statusError, { status: 503 });
        return Response.json(status);
      case "GET /setup/catalogue":
        return Response.json({ revision: 1, status: "current", can_rollback: false, digest: "packages" in status ? digest : undefined });
      case "GET /engine/capabilities":
        return Response.json({ selection: { tts_provider: "local", tts: "q6_k", drama_vram_gb: "8" } });
      case "GET /engines":
        state.reads++;
        return state.pending ?? Response.json({ engines: state.engines });
      case "GET /voices": {
        const response = Response.json({ voices: state.voices, broken: [] } satisfies VoiceListing);
        const decode = response.json.bind(response);
        response.json = async () => {
          const listing = await decode();
          state.listings.push(listing);
          return listing;
        };
        return response;
      }
      case "POST /setup/download":
        status.active = {
          id: "job", ids: [id], status: "downloading", phase: "download", downloaded: 512, total: 1024,
          speedBps: 0, waitingS: 0, parts: [{ id, done: 512, total: 1024 }], startedAt: 1, updatedAt: 1,
        };
        return Response.json({ download: status.active });
      default:
        unexpected.push(route);
        throw new Error(route);
    }
  });
  return state;
}

const reload = () => act(async () => { window.dispatchEvent(new Event(SETTINGS_CHANGED)); });
const refresh = () => act(async () => { refreshEngines(); });
const row = () => document.querySelector<HTMLElement>(selector)!;
const message = () => row().querySelector('[role="status"]')!.textContent;
function click(parent: Element, label: string) {
  const button = Array.from(parent.querySelectorAll("button")).find(item => item.textContent === label);
  expect(button?.disabled, label).toBe(false);
  return act(async () => button!.click());
}

it("skips uninstalled VoxCPM2 but shares MAT's engine read on reopen", async () => {
  const api = server();
  const models = await mount(createElement(ModelsSection));
  expect(message()).toBe(i18n.t("settings.notInstalled"));
  await reload();
  expect(api.reads).toBe(0);
  Object.assign(api.status, { packages: [{
    unitId: MAT3, releaseId: "mat-int8", variant: "int8", kind: "model", family: MAT3,
    version: "3.0", backend: "cpu", label: { en: MAT3 }, digest,
    installedReleaseId: null, selectedReleaseId: null, runningReleaseId: null, previousReleaseId: null,
    held: false, busy: false, restartRequired: false, reason: null,
    downloadBytes: 1024, dependencies: [], actions: ["install"],
  }] });
  await reload();
  expect(models.container.textContent).toContain(i18n.t("mat3.title"));
  expect(api.reads).toBe(1);
  await models.unmount();
  api.install();
  await mount(createElement(ModelsSection));
  expect(message()).toBe(i18n.t("settings.voxcpm2.ready"));
  expect(api.reads).toBe(2);
  expect(api.writes).toEqual([]);
  Reflect.deleteProperty(api.status, "packages");
  await reload();
  expect(api.reads).toBe(2);
});

it("distinguishes a pending read, a missing engine and a missing component across refresh and reopen", async () => {
  const api = server();
  api.install();
  let finish!: (response: Response) => void;
  api.pending = new Promise(resolve => { finish = resolve; });
  const ui = await mount(createElement(ModelsSection));
  for (const lang of LANGS) {
    await act(async () => { await i18n.changeLanguage(lang); });
    expect(message()).toBe(i18n.getFixedT(lang)("settings.voxcpm2.checking"));
  }
  expect(api.reads).toBe(1);
  await act(async () => finish(Response.json({ engines: [higgs] })));
  expect(message()).toBe(i18n.t("settings.voxcpm2.notRegistered"));
  api.pending = null;
  await refresh();
  expect(message()).toBe(i18n.t("settings.voxcpm2.ready"));
  await reload();
  expect(api.reads).toBe(2);
  expect(api.statusReads).toBe(2);
  expect(document.querySelectorAll(selector)).toHaveLength(1);
  await ui.unmount();
  const reopened = await mount(createElement(ModelsSection));
  expect(api.reads).toBe(3);
  expect(api.statusReads).toBe(3);
  expect(document.querySelectorAll(selector)).toHaveLength(1);
  await click(row(), i18n.t("settings.redownload"));
  expect(document.querySelector('[role="alertdialog"]')).not.toBeNull();
  api.status.components = api.status.components.filter(c => c.id !== id);
  await reload();
  expect(document.querySelector('[role="alertdialog"]')).toBeNull();
  expect(row()).toBeNull();
  expect(reopened.container.textContent).not.toContain("VoxCPM2");
  await reopened.unmount();
  const absent = await mount(createElement(ModelsSection));
  expect(absent.container.textContent).not.toContain("VoxCPM2");
  expect(api.reads).toBe(3);
  expect(api.writes).toEqual([]);
});

it.each(["unregistered", "unavailable", "failed"])("withholds cached readiness on reopen: %s", async outcome => {
  const api = server();
  api.install();
  const first = await mount(createElement(ModelsSection));
  expect(message()).toBe(i18n.t("settings.voxcpm2.ready"));
  await first.unmount();
  let finish!: (response: Response) => void;
  api.pending = new Promise(resolve => { finish = resolve; });
  await mount(createElement(ModelsSection));
  expect(api.reads).toBe(2);
  expect(message()).toBe(i18n.t("settings.voxcpm2.checking"));
  const reason = "Service offline";
  const engines = outcome === "unregistered" ? [higgs] : [higgs, { ...vox, unavailable: reason }];
  await act(async () => finish(outcome === "failed"
    ? Response.json({ error: "offline" }, { status: 503 })
    : Response.json({ engines })));
  if (outcome === "failed") {
    expect(message()).not.toBe(i18n.t("settings.voxcpm2.ready"));
    expect(message()).not.toBe(i18n.t("settings.voxcpm2.notRegistered"));
    api.pending = null;
    await refresh();
    expect(message()).toBe(i18n.t("settings.voxcpm2.ready"));
  } else {
    expect(message()).toBe(outcome === "unregistered"
      ? i18n.t("settings.voxcpm2.notRegistered")
      : i18n.t("settings.voxcpm2.unavailable", { reason }));
  }
  expect(api.writes).toEqual([]);
});

it.each(["button", "status"])("recovers from an unanswered engine check via %s without reopening", async retry => {
  const api = server();
  api.install();
  api.pending = Promise.resolve(Response.json({ error: "offline" }, { status: 503 }));
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  try {
    await mount(createElement(ModelsSection));
    await act(async () => { await vi.advanceTimersByTimeAsync(10_000); });
    expect(message()).toBe(i18n.t("speech.engineUnavailable"));
    expect(api.reads).toBe(1);
    api.pending = null;
    if (retry === "button") await click(row(), i18n.t("url.retry"));
    else await reload();
    expect(message()).toBe(i18n.t("settings.voxcpm2.ready"));
    expect(api.reads).toBe(2);
    expect(api.writes).toEqual([]);
  } finally {
    vi.useRealTimers();
  }
});

it("keeps a slow engine check alive through repeated polls of another download", async () => {
  const api = server();
  api.install();
  api.status.active = {
    id: "other", ids: ["audio8"], status: "downloading", phase: "download", downloaded: 512, total: 1024,
    speedBps: 0, waitingS: 0, parts: [{ id: "audio8", done: 512, total: 1024 }], startedAt: 1, updatedAt: 1,
  };
  let finish!: (response: Response) => void;
  api.pending = new Promise(resolve => { finish = resolve; });
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "setInterval", "clearInterval"] });
  try {
    const ui = await mount(createElement(ModelsSection));
    await act(async () => { await vi.advanceTimersByTimeAsync(10_000); });
    const polls = api.statusReads;
    await act(async () => { await vi.advanceTimersByTimeAsync(3_000); });
    expect(api.statusReads).toBeGreaterThanOrEqual(polls + 3);
    expect(api.reads).toBe(1);
    expect(message()).toBe(i18n.t("speech.engineUnavailable"));
    await act(async () => finish(Response.json({ engines: [higgs, vox] })));
    expect(message()).toBe(i18n.t("settings.voxcpm2.ready"));
    expect(row().textContent).not.toContain(i18n.t("url.retry"));
    await reload();
    expect(api.reads).toBe(1);
    expect(api.writes).toEqual([]);
    await ui.unmount();
  } finally {
    vi.useRealTimers();
  }
});

it.each([true, false])("reports failed setup refresh instead of trusting cached installed=%s", async installed => {
  const api = server();
  if (installed) api.install();
  const first = await mount(createElement(ModelsSection));
  expect(message()).toBe(i18n.t(installed ? "settings.voxcpm2.ready" : "settings.notInstalled"));
  await first.unmount();
  const privatePath = "C:\\Users\\PrivateOwner\\Models\\voxcpm2.gguf";
  api.statusError = "Catalogue failed: " + privatePath;
  const { container } = await mount(createElement(ModelsSection));
  const alert = Array.from(container.querySelectorAll('[role="alert"]'))
    .find(item => item.textContent?.includes(vox.name))!;
  for (const lang of LANGS) {
    await act(async () => { await i18n.changeLanguage(lang); });
    const t = i18n.getFixedT(lang);
    expect(alert?.textContent).toContain(t("setup.catalogError"));
    expect(alert.textContent).toContain("VoxCPM2");
    expect(alert.textContent).toContain(t("url.retry"));
    expect(container.textContent).not.toContain("Catalogue failed:");
    expect(container.textContent).not.toContain(privatePath);
    expect(container.textContent).not.toContain("PrivateOwner");
    expect(row()).toBeNull();
    expect(container.textContent).not.toContain(t("settings.voxcpm2.ready"));
    expect(alert.textContent).not.toContain(t("settings.notInstalled"));
  }
  expect(container.querySelector('[data-model="audio8"]')).not.toBeNull();
  api.statusError = "";
  await click(alert, i18n.t("url.retry"));
  expect(container.querySelector('[role="alert"]')).toBeNull();
  expect(message()).toBe(i18n.t(installed ? "settings.voxcpm2.ready" : "settings.notInstalled"));
  expect(api.writes).toEqual([]);
});

it.each(["external", "download"])("checks engines once when installation finishes while the catalogue is closed: %s", async source => {
  const api = server();
  api.engines = [higgs, { ...vox, unavailable: "Missing GGUF" }];
  const first = await mount(createElement(ModelsSection));
  expect(message()).toBe(i18n.t("settings.notInstalled"));
  expect(api.reads).toBe(0);
  const change = vi.fn();
  const picker = await mount(createElement(EngineSelect, {
    value: "higgs", onChange: change, voice: "Saved", lang: "en", label: "Engine",
    inherit: "Project", inheritEngine: "higgs", projectEngine: "higgs",
  }));
  const option = () => picker.container.querySelector<HTMLOptionElement>('option[value="voxcpm2"]')!;
  expect(option().disabled).toBe(true);
  if (source === "download") {
    await click(row(), i18n.t("setup.downloadOne"));
    await click(first.container.querySelector('[role="alertdialog"]')!, i18n.t("setup.downloadOne"));
    expect(row().textContent).toContain("50%");
  }
  await first.unmount();
  const reads = api.reads;
  api.install();
  if (source === "download") api.status.active!.status = "completed";
  let finish!: (response: Response) => void;
  api.pending = new Promise(resolve => { finish = resolve; });
  await mount(createElement(ModelsSection));
  expect(api.reads).toBe(reads + 1);
  expect(message()).toBe(i18n.t("settings.voxcpm2.checking"));
  expect(option()).toBeNull();
  await act(async () => finish(Response.json({ engines: [higgs, vox] })));
  expect(message()).toBe(i18n.t("settings.voxcpm2.ready"));
  expect(option().disabled).toBe(false);
  expect(change).not.toHaveBeenCalled();
  expect(api.reads).toBe(reads + 1);
  expect(api.writes).toEqual(source === "download" ? [{ route: "POST /setup/download", body: { ids: [id] } }] : []);
});

it("joins the open picker's settlement request when returning from Storage", async () => {
  const api = server();
  api.engines = [higgs, { ...vox, unavailable: "Missing GGUF" }];
  const seed = await mount(createElement(ModelsSection));
  await seed.unmount();
  const models = await mount(createElement(ModelsSection));
  const change = vi.fn();
  const picker = await mount(createElement(EngineSelect, {
    value: "higgs", onChange: change, voice: "Saved", lang: "en", label: "Engine",
    inherit: "Project", inheritEngine: "higgs", projectEngine: "higgs",
  }));
  const option = () => picker.container.querySelector<HTMLOptionElement>('option[value="voxcpm2"]')!;
  await click(row(), i18n.t("setup.downloadOne"));
  await click(models.container.querySelector('[role="alertdialog"]')!, i18n.t("setup.downloadOne"));
  await click(models.container, i18n.t("engineTable.storage"));
  expect(row().textContent).toContain("50%");
  expect(row().querySelector('[role="status"]')).toBeNull();
  const reads = api.reads;
  let finish!: (response: Response) => void;
  api.pending = new Promise(resolve => { finish = resolve; });
  api.install();
  api.status.active!.status = "completed";
  await reload();
  expect(api.reads).toBe(reads + 1);
  await click(models.container, i18n.t("settings.roleTts"));
  expect(api.reads).toBe(reads + 1);
  expect(message()).toBe(i18n.t("settings.voxcpm2.checking"));
  expect(option()).toBeNull();
  await act(async () => finish(Response.json({ engines: [higgs, vox] })));
  expect(message()).toBe(i18n.t("settings.voxcpm2.ready"));
  expect(option().disabled).toBe(false);
  expect(change).not.toHaveBeenCalled();
  expect(api.writes).toEqual([{ route: "POST /setup/download", body: { ids: [id] } }]);
});

it.each(["Missing GGUF", null])("rechecks external installations instead of reusing %s", async previous => {
  const api = server();
  api.engines = [higgs, { ...vox, unavailable: previous }];
  const commits: string[] = [];
  await mount(createElement(Profiler, {
    id: "models",
    onRender: () => { if (row()) commits.push(message()); },
  }, createElement(ModelsSection)));
  expect(message()).toBe(i18n.t("settings.notInstalled"));
  expect(api.reads).toBe(0);
  const change = vi.fn();
  const picker = await mount(createElement(EngineSelect, {
    value: "higgs", onChange: change, voice: "Saved", lang: "en", label: "Engine",
    inherit: "Project", inheritEngine: "higgs", projectEngine: "higgs",
  }));
  const option = () => picker.container.querySelector<HTMLOptionElement>('option[value="voxcpm2"]')!;
  expect(option().disabled).toBe(previous !== null);
  expect(api.reads).toBe(1);
  commits.length = 0;
  const reads = api.reads;
  let finish!: (response: Response) => void;
  api.pending = new Promise(resolve => { finish = resolve; });
  api.install();
  await reload();
  expect(commits[0]).toBe(i18n.t("settings.voxcpm2.checking"));
  expect(commits).not.toContain(i18n.t("settings.voxcpm2.ready"));
  expect(api.reads).toBe(reads + 1);
  expect(message()).toBe(i18n.t("settings.voxcpm2.checking"));
  const unavailable = previous === null ? "Service offline" : null;
  await act(async () => finish(Response.json({ engines: [higgs, { ...vox, unavailable }] })));
  expect(option().disabled).toBe(unavailable !== null);
  expect(change).not.toHaveBeenCalled();
  expect(message()).toBe(unavailable === null
    ? i18n.t("settings.voxcpm2.ready")
    : i18n.t("settings.voxcpm2.unavailable", { reason: unavailable }));
  await reload();
  expect(api.reads).toBe(reads + 1);
  expect(api.writes).toEqual([]);
});

it("requires a fresh click when a component returns after disappearing during confirmation", async () => {
  const api = server();
  api.install();
  const { container } = await mount(createElement(ModelsSection));
  const dialog = () => container.querySelector('[role="alertdialog"]');
  await click(row(), i18n.t("settings.redownload"));
  expect(dialog()).not.toBeNull();
  api.status.components = api.status.components.filter(c => c.id !== id);
  await reload();
  expect(dialog()).toBeNull();
  api.status.components.push(api.component);
  await reload();
  expect(dialog()).toBeNull();
  await click(row(), i18n.t("settings.redownload"));
  expect(dialog()).not.toBeNull();
  await click(dialog()!, i18n.t("common.cancel"));
  expect(api.writes).toEqual([]);
});

it("localizes the visible row, availability and download controls in seven languages", async () => {
  expect(LANGS).toHaveLength(7);
  const api = server();
  await mount(createElement(ModelsSection));
  const reason = "Service offline";
  for (const lang of LANGS) {
    await act(async () => { await i18n.changeLanguage(lang); });
    const t = i18n.getFixedT(lang);
    api.component.installed = false;
    api.component.fitsVram = true;
    await reload();
    expect(row().textContent).toContain(t("settings.voxcpm2.hint"));
    expect(message()).toBe(t("settings.notInstalled"));
    expect(row().textContent).toContain(t("setup.downloadOne"));
    api.component.fitsVram = false;
    await reload();
    expect(row().textContent).toContain(t("setup.noVramShort"));
    expect(row().textContent).not.toContain(t("setup.downloadOne"));
    api.install();
    await reload();
    expect(row().textContent).toContain(t("settings.redownload"));
    expect(message()).toBe(t("settings.voxcpm2.ready"));
    api.engines = [higgs, { ...vox, unavailable: " " + reason + " " }];
    await refresh();
    expect(message()).toBe(t("settings.voxcpm2.unavailable", { reason }));
    api.engines = [higgs];
    await refresh();
    expect(message()).toBe(t("settings.voxcpm2.notRegistered"));
    api.engines = [higgs, vox];
    await refresh();
  }
  expect(api.writes).toEqual([]);
});

it.each(["   ", { detail: "internal" }])("never renders an empty or technical reason: %j", async unavailable => {
  const api = server();
  api.install();
  api.pending = Promise.resolve(Response.json({ engines: [{ ...vox, unavailable }] }));
  await mount(createElement(ModelsSection));
  expect(message()).toBe(i18n.t("speech.engineUnavailable"));
  expect(api.writes).toEqual([]);
});

it.each(["Saved reference text", null])("only installs on confirmation and preserves the chosen reference (%s)", async transcript => {
  const api = server();
  api.engines = [higgs, { ...vox, unavailable: "Missing GGUF" }];
  api.voices = [voice("Saved", transcript)];
  const change = vi.fn();
  const picker = (value: string) => createElement(EngineSelect, {
    value, onChange: change, voice: "Saved", lang: "en", label: "Engine",
    inherit: "Project", inheritEngine: "higgs", projectEngine: "higgs",
  });
  const models = await mount(createElement(ModelsSection));
  const select = await mount(picker("higgs"));
  const field = () => document.querySelector<HTMLSelectElement>('select[aria-label="Engine"]')!;
  const option = () => field().querySelector<HTMLOptionElement>('option[value="voxcpm2"]')!;
  expect(option().disabled).toBe(true);
  expect(field().value).toBe("higgs");
  expect(message()).toBe(i18n.t("settings.notInstalled"));
  const download = i18n.t("setup.downloadOne");
  const dialog = () => document.querySelector('[role="alertdialog"]')!;
  await click(row(), download);
  expect(dialog().textContent).toContain("VoxCPM2");
  await click(dialog(), i18n.t("common.cancel"));
  expect(dialog()).toBeNull();
  await models.unmount();
  expect(api.writes).toEqual([]);
  expect(change).not.toHaveBeenCalled();
  const reopened = await mount(createElement(ModelsSection));
  await click(row(), download);
  expect(api.writes).toEqual([]);
  const reads = api.reads;
  await click(dialog(), download);
  expect(dialog()).toBeNull();
  expect(row().textContent).toContain("50%");
  expect(option().disabled).toBe(true);
  api.install();
  api.status.active!.status = "completed";
  api.engines = [higgs, vox];
  let finish!: (response: Response) => void;
  api.pending = new Promise(resolve => { finish = resolve; });
  await reload();
  expect(api.reads).toBe(reads + 1);
  expect(message()).toBe(i18n.t("settings.voxcpm2.checking"));
  expect(option()).toBeNull();
  api.pending = null;
  await act(async () => finish(Response.json({ engines: api.engines })));
  expect(api.reads).toBe(reads + 1);
  expect(message()).toBe(i18n.t("settings.voxcpm2.ready"));
  expect(option().disabled).toBe(false);
  expect(field().value).toBe("higgs");
  expect(change).not.toHaveBeenCalled();
  expect(reopened.container.querySelector<HTMLSelectElement>('[data-model="higgs-q6_k"] select')!.value).toBe("higgs-q6_k");
  expect(reopened.container.querySelector<HTMLSelectElement>("#drama-vram")!.value).toBe("8");
  expect(reopened.container.querySelector('[data-model="audio8"]')).not.toBeNull();
  act(() => {
    field().value = id;
    field().dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(change.mock.calls).toEqual([[id, undefined]]);
  await select.unmount();
  api.voices.unshift(voice("New", "Other text"));
  await mount(picker(change.mock.calls[0][0]));
  expect(field().value).toBe(id);
  expect(change.mock.calls).toEqual([[id, undefined]]);
  expect(api.listings).toHaveLength(2);
  for (const listing of api.listings) {
    expect(listing.voices.find(item => item.name === "Saved")).toMatchObject({ name: "Saved", transcript });
  }
  expect(api.writes).toEqual([{ route: "POST /setup/download", body: { ids: [id] } }]);
});
