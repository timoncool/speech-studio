// @vitest-environment happy-dom
import { act, createElement } from "react";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import ModelsSection from "../src/components/setup/ModelsSection";
import { BASE, SELECTION_CHANGED, type Capabilities, type Selection, type SetupStatus } from "../src/lib/api";
import { subscribeEngines } from "../src/lib/engines";
import i18n from "../src/lib/i18n";
import { SETTINGS_CHANGED } from "../src/lib/mcpBridge";
import type { SetupCatalogue } from "../src/lib/useSetupStatus";
import { mount } from "./support/mounted";

vi.hoisted(() => {
  vi.stubGlobal("fetch", async (input: string, init: RequestInit) => {
    if (input === "/settings/ui-lang" && init.method === "PUT") return Response.json({ ok: true });
    throw new Error(`Unexpected initial request: ${input}`);
  });
});

const previous = "D:\\Higgs\\Old";
const folder = "E:\\Полные модели\\Голос v3";
const missing = "Saved directory is missing";
const local = { tts_provider: "local", tts: "q6_k" };
const broken = { ...local, higgs_model: previous, higgs_model_error: missing };

function capabilities(selection: Selection) {
  return Response.json({
    device: "cpu", tts_quant: "q6_k", asr_model: "parakeet", asr_label: "Parakeet",
    ffmpeg: true, languages: ["ru"], voice_modes: ["clone"], selection,
  } satisfies Capabilities);
}

const status: SetupStatus = {
  components: ["higgs", "higgs-q6_k", "higgs-q4_k_m", "drama3"].map((id) => ({
    id, name: id, purpose: "", requirement: "optional", delivery: "download",
    size: 1024, installed: true, bytesOnDisk: 1024, spaceNeeded: 0, missing: [],
  })),
  ready: true, updates: [], downloadPending: 0, driverOk: true, llamaBuild: "cpu", llamaNote: null,
  modelsDir: "C:\\Models", freeBytes: 4096, active: null,
  gpu: { nvidia: false, cards: [], cuda13Ok: false, minDriver: 580, minCompute: "7.5", reason: "no_nvidia" },
};
const catalogue: SetupCatalogue = {
  revision: 1, updated_at: "2026-01-01", source: "built_in", can_rollback: false, status: "current",
  overrides_count: 0, built_in_revision: 1, checked_at: null, checked_url: null, refresh_error: null,
};

function http(engineReads: number) {
  const requests: { route: string; headers: Headers; body: unknown }[] = [];
  const unexpected: string[] = [];
  const events = vi.fn();
  const invalidations = vi.fn();
  const unsubscribe = subscribeEngines(invalidations);
  window.addEventListener(SELECTION_CHANGED, events);
  const server = {
    events, invalidations,
    dir: null as string | null,
    read: (): Response | Promise<Response> => capabilities(broken),
    write: (): Response | Promise<Response> => { throw new Error("Unexpected write"); },
    reads: () => requests.filter((r) => r.route === "GET /engine/capabilities").length,
    posts: () => requests.filter((r) => r.route.startsWith("POST ")).map(({ route, body }) => ({ route, body })),
  };
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("fetch", async (input: string, init: RequestInit) => {
    const route = (init.method ?? "GET") + " " + new URL(input, window.location.href).pathname;
    if (input !== BASE + route.split(" ")[1] || (route.startsWith("GET ") && init.body !== undefined)) {
      unexpected.push(route);
      throw new Error(route);
    }
    requests.push({ route, headers: new Headers(init.headers), body: init.body ? JSON.parse(String(init.body)) : undefined });
    switch (route) {
      case "GET /engines": return Response.json({ engines: [] });
      case "GET /engine/capabilities": return server.read();
      case "POST /pick-folder": return Response.json({ dir: server.dir });
      case "POST /engine/select": return server.write();
      case "GET /voices/voxcpm/status": return Response.json({ profiles: [], devices: [], datasets: [] });
      case "GET /setup/status": return Response.json(status);
      case "GET /setup/catalogue": return Response.json(catalogue);
      case "GET /engine/google/settings": return Response.json({ configured: false, source: null, environment_variable: "GOOGLE_API_KEY" });
      default:
        unexpected.push(route);
        throw new Error(route);
    }
  });
  onTestFinished(() => {
    unsubscribe();
    window.removeEventListener(SELECTION_CHANGED, events);
    vi.unstubAllGlobals();
    expect(unexpected).toEqual([]);
    expect(requests.filter(r => r.route === "GET /engines")).toHaveLength(engineReads);
    expect(server.reads()).toBeGreaterThan(0);
    for (const { headers, route } of requests) {
      expect(headers.get("x-speech-window"), route).toMatch(/\S/);
      expect(headers.has("x-dictionary-rev"), route).toBe(false);
      expect(headers.has("x-project-rev"), route).toBe(false);
    }
  });
  return server;
}

function deferredResponse() {
  let resolve!: (response: Response) => void;
  const promise = new Promise<Response>((fulfill) => { resolve = fulfill; });
  return { promise, resolve };
}

const pick = "listen.watchPick";
const apply = "settings.higgsModelApply";
const clear = "settings.higgsModelClear";
type ButtonKey = typeof pick | typeof apply | typeof clear | "url.retry";

async function openModels() {
  const { container, unmount } = await mount(createElement(ModelsSection, { part: "models" }));
  const panel = () => container.querySelector<HTMLElement>('[data-settings-part="higgs_model"]');
  const input = () => panel()!.querySelector("input")!;
  const button = (key: ButtonKey) => Array.from(panel()!.querySelectorAll("button"))
    .find((item) => item.textContent === i18n.t(key))!;
  return {
    panel, input, button, unmount,
    output: () => panel()!.querySelector("output")?.textContent,
    quant: () => container.querySelector<HTMLSelectElement>('[data-model="higgs-q6_k"] select')!,
    click: (key: ButtonKey) => act(async () => button(key).click()),
    type: (value: string) => act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input(), value);
      input().dispatchEvent(new Event("input", { bubbles: true }));
    }),
    reload: () => act(async () => { window.dispatchEvent(new Event(SETTINGS_CHANGED)); }),
  };
}

const browseRequest = { route: "POST /pick-folder", body: {} };
const selectRequest = (value: string) => ({ route: "POST /engine/select", body: { key: "higgs_model", value } });

describe("Models → local voicing → external Higgs through the HTTP client", () => {
  it("only applies explicitly, once, then shows the POST confirmation and follows the event's fresh GET", async () => {
    const server = http(2);
    const ui = await openModels();
    expect(ui.quant().value).toBe("higgs-q6_k");
    await ui.type("F:\\Draft");
    await ui.click(pick);
    expect(ui.input().value).toBe("F:\\Draft");
    expect(ui.output()).toBe(previous);
    server.dir = folder;
    await ui.click(pick);
    expect(ui.input().value).toBe(folder);
    expect(ui.output()).toBe(previous);
    expect(server.posts()).toEqual([browseRequest, browseRequest]);
    expect(server.events).not.toHaveBeenCalled();

    const post = deferredResponse();
    const read = deferredResponse();
    server.write = () => post.promise;
    server.read = () => read.promise;
    await act(async () => {
      ui.button(apply).click();
      ui.button(apply).click();
    });
    expect(ui.button(clear).disabled).toBe(true);
    expect(server.posts()).toEqual([browseRequest, browseRequest, selectRequest(folder)]);
    expect(ui.output()).toBe(previous);
    expect(server.events).not.toHaveBeenCalled();
    expect(server.invalidations).not.toHaveBeenCalled();
    await act(async () => post.resolve(Response.json({ higgs_model: folder })));
    expect(server.events).toHaveBeenCalledTimes(1);
    expect(server.invalidations).toHaveBeenCalledTimes(1);
    expect(server.reads()).toBe(2);
    expect(ui.output()).toBe(folder);
    expect(ui.panel()!.textContent).not.toContain(missing);
    expect(ui.quant().value).toBe("higgs-q6_k");
    await ui.type("D:\\Next edit");
    await act(async () => read.resolve(capabilities({ ...local, higgs_model: folder, higgs_model_error: missing })));
    expect(ui.output()).toBe(folder);
    expect(ui.panel()!.textContent).toContain(missing);
    expect(ui.input().value).toBe("D:\\Next edit");
    expect(server.posts()).toHaveLength(3);
  });

  it.each([409, 500])("keeps the draft and saved problem on HTTP %i; Clear cannot race another write", async (code) => {
    const server = http(2);
    const ui = await openModels();
    server.write = () => Response.json({ error: "cannot_save" }, { status: code });
    await ui.type(folder);
    await ui.click(apply);
    expect(server.posts()).toEqual([selectRequest(folder)]);
    expect(server.events).not.toHaveBeenCalled();
    expect(server.invalidations).not.toHaveBeenCalled();
    expect(server.reads()).toBe(1);
    expect(ui.output()).toBe(previous);
    expect(ui.input().value).toBe(folder);
    expect(ui.input().disabled).toBe(false);
    expect(ui.button(apply).disabled).toBe(false);
    expect(ui.panel()!.textContent).toContain(i18n.t("prefs.saveFailed", {
      error: `${i18n.t("downloads.errHttp")} (${code})`,
    }));
    expect(ui.panel()!.textContent).not.toContain("cannot_save");
    expect(ui.panel()!.textContent).toContain(missing);

    const post = deferredResponse();
    server.write = () => post.promise;
    server.read = () => capabilities(local);
    await ui.click(clear);
    expect(ui.button(apply).disabled).toBe(true);
    expect(ui.button(clear).disabled).toBe(true);
    await ui.click(clear);
    await ui.click(apply);
    expect(ui.output()).toBe(previous);
    await act(async () => post.resolve(Response.json({ ...local, higgs_model: "none" })));
    expect(server.posts()).toEqual([selectRequest(folder), selectRequest("none")]);
    expect(server.events).toHaveBeenCalledTimes(1);
    expect(server.invalidations).toHaveBeenCalledTimes(1);
    expect(server.reads()).toBe(2);
    expect(ui.output()).toBe(i18n.t("listen.watchNoFolder"));
    expect(ui.input().value).toBe("");
    expect(ui.panel()!.querySelector('[role="alert"]')).toBeNull();
    expect(ui.quant().value).toBe("higgs-q6_k");
    expect(ui.quant().disabled).toBe(false);
  });

  it("reopens after closing during save, reports disappearance, restores explicitly and retries a failed read", async () => {
    const server = http(4);
    const post = deferredResponse();
    server.write = () => post.promise;
    server.read = () => capabilities(local);
    const first = await openModels();
    await first.type(folder);
    await first.click(apply);
    await first.unmount();
    const restored = { ...local, higgs_model: folder };
    await act(async () => post.resolve(Response.json(restored)));
    expect(server.reads()).toBe(1);
    expect(server.invalidations).toHaveBeenCalledTimes(1);
    server.read = () => capabilities({ ...restored, higgs_model_error: missing });
    const ui = await openModels();
    expect(ui.input().value).toBe(folder);
    expect(ui.panel()!.textContent).toContain(missing);
    server.write = () => Response.json(restored);
    server.read = () => new Response("Offline", { status: 503 });
    await ui.click(apply);
    expect(ui.output()).toBe(folder);
    expect(ui.panel()!.textContent).not.toContain(missing);
    expect(ui.panel()!.textContent).toContain("Offline");
    server.read = () => capabilities(restored);
    await ui.click("url.retry");
    expect(ui.panel()!.querySelector('[role="alert"]')).toBeNull();
    server.read = () => capabilities({ ...restored, tts_provider: "google" });
    await ui.reload();
    expect(ui.panel()).toBeNull();
    server.read = () => capabilities(restored);
    await ui.reload();
    expect(ui.output()).toBe(folder);
    expect(server.posts()).toEqual([selectRequest(folder), selectRequest(folder)]);
  });

  it("ignores an older first hydration after a newer capabilities response without losing manual input", async () => {
    const server = http(1);
    const stale = deferredResponse();
    server.read = () => stale.promise;
    const ui = await openModels();
    expect(ui.output()).toBeUndefined();
    await ui.type(folder);
    expect(ui.button(apply).disabled).toBe(true);
    server.read = () => capabilities(broken);
    await ui.reload();
    expect(ui.output()).toBe(previous);
    await act(async () => stale.resolve(capabilities(local)));
    expect(ui.output()).toBe(previous);
    expect(ui.input().value).toBe(folder);
    expect(ui.panel()!.textContent).toContain(missing);
    expect(server.posts()).toEqual([]);
  });
});
