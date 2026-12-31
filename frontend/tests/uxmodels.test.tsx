import "./support/initialLanguage";
import { act } from "react";
import { expect, it, onTestFinished, vi } from "vitest";
import ModelsSection from "../src/components/setup/ModelsSection";
import { BASE } from "../src/lib/api";
import i18n from "../src/lib/i18n";
import { openSettings } from "../src/lib/settingsNav";
import { mount } from "./support/mounted";

function server() {
  const route = { route_id: "ready", task: "tts", model: "Voice", engine: "audio.cpp",
    mode: "offline", planned_backend: "cpu", languages: ["fr"], packages: [], usable: true,
    profile_params: { request: { voice_id: { type: "string", enum: ["Ada", "Leo"] } } } };
  const status = { components: [], gpu: { cards: [] }, active: null, packages: [],
    engine_capabilities: { schema: 1, routes: [
      { ...route, route_id: "missing", planned_backend: "cuda", targets: [], languages: ["en"] },
      route, { ...route, route_id: "listen", task: "asr" },
      { ...route, route_id: "live-mode", task: "live" },
    ] } };
  const io = { read: async () => Response.json(status) };
  const posts: string[] = [];
  const mock = vi.spyOn(globalThis, "fetch").mockImplementation(async (url, init) => {
    if (init?.method === "POST") posts.push(String(url));
    if (url === BASE + "/setup/status") return io.read();
    if (url === BASE + "/setup/catalogue") return Response.json({
      revision: 1, digest: "a".repeat(64), status: "built-in", check_status: "idle",
    });
    if (url === BASE + "/engines") return Response.json({ engines: [] });
    return Response.json({ asr_engines: ["tinyasr"], selection: {
      tinyasr_pack: "tinyasr-unavailable", tinyasr_dictation_lang: "fr",
    } });
  });
  onTestFinished(() => mock.mockRestore());
  return { io, status, posts };
}

async function screen(focus?: string) {
  const { container } = await mount(<ModelsSection focus={focus} />);
  const tab = (name: string) => [...container.querySelectorAll<HTMLButtonElement>('[role="tab"]')]
    .find(button => button.textContent === name)!;
  const select = (name: string) => container.querySelector<HTMLSelectElement>(`select[aria-label="${name}"]`)!;
  const route = () => select(i18n.t("modelSettings.title"));
  return { container, tab, select, route };
}

it("lets the user open recognition before the first status response", async () => {
  const { io, status, posts } = server();
  let finish!: () => void;
  io.read = () => new Promise(resolve => { finish = () => resolve(Response.json(status)); });
  const view = await screen();
  expect(view.container.firstElementChild?.getAttribute("role")).toBe("tablist");
  expect(view.container.querySelector('[role="status"]')?.textContent).toBe(i18n.t("engineTable.loading"));
  await act(async () => view.tab(i18n.t("settings.roleAsr")).click());
  await act(async () => finish());
  expect(view.route().value).toBe("listen");
  expect(posts).toEqual([]);
});

it("opens a usable route before missing devices and retains an explicit choice across tasks", async () => {
  const { posts } = server();
  const view = await screen();
  expect(view.route().value).toBe("ready");
  expect(view.route().closest("details")).toBeNull();
  expect(view.container.querySelector('[data-model="tinyasr"]')).toBeNull();
  expect(view.container.textContent).toContain(i18n.t("uxmodels.presets") + ": Ada, Leo");
  expect(view.container.querySelector("details")?.open).toBe(false);
  await act(async () => {
    view.route().value = "missing";
    view.route().dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(view.container.textContent).toContain("target_missing");
  await act(async () => view.tab("live").click());
  expect(view.route().value).toBe("live-mode");
  await act(async () => view.tab(i18n.t("engineTable.engines")).click());
  expect(view.route()).toBeNull();
  expect(view.container.textContent).toContain(i18n.t("up08.title"));
  expect(view.container.querySelector('[data-model="tinyasr"]')).toBeNull();
  await act(async () => view.tab(i18n.t("settings.roleTts")).click());
  expect(view.route().value).toBe("missing");
  expect(posts).toEqual([]);
});

it("opens dictation links and keeps unavailable pack and language visible without saving", async () => {
  const { posts } = server();
  const view = await screen("tinyasr/fr");
  expect(view.tab(i18n.t("settings.roleAsr")).getAttribute("aria-selected")).toBe("true");
  expect(document.activeElement).toBe(view.container.querySelector('[data-model="tinyasr"]'));
  expect(view.select(i18n.t("tinyAsrLanguages.preference")).value).toBe("tinyasr-unavailable");
  expect(view.select(i18n.t("tinyAsrLanguages.dictationLanguage")).value).toBe("fr");
  expect(view.select(i18n.t("tinyAsrLanguages.title")).value).toBe("fr");
  await act(async () => view.tab(i18n.t("settings.roleTts")).click());
  await act(async () => openSettings("models:tinyasr/en"));
  expect(view.select(i18n.t("tinyAsrLanguages.title")).value).toBe("en");
  expect(document.activeElement).toBe(view.container.querySelector('[data-model="tinyasr"]'));
  expect(posts).toEqual([]);
});
