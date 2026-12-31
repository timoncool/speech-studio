import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, expectTypeOf, it, vi } from "vitest";
import type { ParseKeys, TypeOptions } from "i18next";
import type {} from "../src/i18next";
import type {} from "../src/locales/additions/pr005c";
import type { LocaleAdditions } from "../src/locales/additions";
import type { Requirement, ModeKey } from "../src/lib/requirements";
import pr005c from "../src/locales/additions/pr005c.json";

const transport = vi.fn<typeof fetch>(async () => new Response("{}"));
vi.stubGlobal("fetch", transport);
const { default: i18n } = await import("../src/lib/i18n");
const { bundles, LANGS } = await import("../src/locales/additions");
const { default: ModelsSection } = await import("../src/components/setup/ModelsSection");
const { default: DownloadProgress } = await import("../src/components/DownloadProgress");
const { api, SELECTION_CHANGED, SetupError, WINDOW_ID } = await import("../src/lib/api");
const { fmtBytes } = await import("../src/lib/format");
const { subscribeEngines } = await import("../src/lib/engines");

const leaves = [
  "base", "ru", "custom", "design", "supertonic", "ready", "repair", "activate", "missing", "size", "resume", "unknown", "changed",
  "backend_unavailable", "external_server_missing", "unsupported_platform", "missing_pin", "missing_status", "invalid_pin_path",
  "library", "module", "server", "runtime", "codec", "talker", "stress", "graph", "config", "style", "license",
] as const;

function validate(tree: Record<string, string>) {
  expect(Object.keys(tree).sort()).toEqual([...leaves].sort());
  for (const leaf of leaves) {
    expect(tree[leaf].trim()).not.toBe("");
    expect(tree[leaf].match(/{{\w+}}/g) ?? null).toEqual(leaf === "missing" ? ["{{parts}}"] : leaf === "size" ? ["{{size}}"] : null);
  }
}

it("resolves every translated key locally with strict types", () => {
  expectTypeOf<LocaleAdditions["pr005c"]>().toEqualTypeOf<typeof pr005c.en>();
  expectTypeOf<TypeOptions["strictKeyChecks"]>().toEqualTypeOf<true>();
  expectTypeOf<"synthesisSetup.codec">().toExtend<ParseKeys>();
  expectTypeOf<"synthesisSetup.notAKey">().not.toExtend<ParseKeys>();
  for (const lang of LANGS) {
    const tree = pr005c[lang].synthesisSetup;
    validate(tree);
    expect(bundles[lang].synthesisSetup).toEqual(tree);
    for (const leaf of leaves) {
      const key = `synthesisSetup.${leaf}` as const;
      if (lang !== "en") expect(tree[leaf]).not.toBe(pr005c.en.synthesisSetup[leaf]);
      expect(i18n.getResource(lang, "t", key)).toBe(tree[leaf]);
      const result = i18n.getFixedT(lang)(key, { returnDetails: true, size: "7", parts: "X" });
      expect(result.usedLng).toBe(lang);
      expect(result.res).not.toBe(key);
    }
  }
  const incomplete: Record<string, string> = { ...pr005c.ru.synthesisSetup };
  delete incomplete.codec;
  expect(() => validate(incomplete)).toThrow();
});

type Role = Requirement["parts"][number]["role"];
function row(key: ModeKey, missing?: Role): Requirement {
  const roles: Role[] = key === "supertonic"
    ? ["server", ...Array<Role>(4).fill("graph"), "config", "config", "license", ...Array<Role>(10).fill("style")]
    : key.startsWith("qwen-base") ? ["server", "codec", "talker"] : ["library", "module", "codec", "talker"];
  if (key.startsWith("qwen-base-ru")) roles.push("stress");
  return {
    key, target: "approved-" + key, backend: "vulkan", reason: null, state: missing ? "missing" : "ready", downloadBytes: missing ? 1024 : 0,
    parts: roles.map((role, index) => ({
      role, componentId: role, destRel: "models/" + role + index, bytes: 1024,
      missing: role === missing && index === roles.indexOf(role), external: false,
    })),
  };
}

const modes = (quant: "Q4_K_M" | "Q8_0", codec: boolean) => [
  row(`qwen-base:${quant}`, codec ? undefined : "codec"),
  row(`qwen-base-ru:${quant}`, codec ? "stress" : "codec"),
  row(`qwen-custom:${quant}`, codec ? "module" : "codec"),
  row(`qwen-design:${quant}`, codec ? "library" : "codec"),
];
let rows: Requirement[] | undefined;
let downloading: boolean;
let pausedRepair: boolean;
let fitsVram: boolean;
let freeBytes: number;
let q8Complete: boolean;
let activeQuant: string;
let selectionDelay: Promise<void> | undefined;
const selections: unknown[] = [];
let root: Root;
let container: HTMLDivElement;
let download: () => Promise<Response>;
const posts: RequestInit[] = [];
const response = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { "Content-Type": "application/json" } });

beforeEach(async () => {
  vi.stubGlobal("fetch", transport);
  posts.length = 0;
  selections.length = 0;
  downloading = false;
  pausedRepair = false;
  fitsVram = true;
  freeBytes = 100000;
  q8Complete = true;
  activeQuant = "Q4_K_M";
  selectionDelay = undefined;
  rows = [...modes("Q4_K_M", false), ...modes("Q8_0", false), row("supertonic")];
  download = async () => response({ download: { status: "completed" } });
  transport.mockImplementation(async (input, init = {}) => {
    const path = new URL(String(input), location.href).pathname;
    if (path === "/setup/download") {
      posts.push(init);
      return download();
    }
    if (path === "/setup/status") return response({
      requirements: rows, updates: [], gpu: { cards: [] }, freeBytes, modelsDir: "models",
      active: downloading ? { ids: ["supertonic3"], parts: [], status: "downloading", total: 0, phase: "" }
        : pausedRepair ? { id: "paused-plan", ids: ["wide"], requirement: base, parts: [], status: "paused", total: 0, phase: "" } : null,
      components: ["qwen3-tts", "qwen3-tts-q8_0", "qwen3-tts-design", "qwen3-tts-design-q8_0", "supertonic3"].map(id =>
        ({ id, fitsVram, name: id, installed: id !== "qwen3-tts-q8_0" || q8Complete, delivery: "download",
          size: 50000, bytesOnDisk: 50000, missing: [], spaceNeeded: 0 })),
    });
    if (path === "/engine/capabilities") return response({ selection: { qwen_tts_quant: activeQuant } });
    if (path === "/engine/select") {
      const body = JSON.parse(String(init.body));
      selections.push(body);
      await selectionDelay;
      if (body.id === "qwen3-tts-q8_0") activeQuant = "Q8_0";
      return response({ qwen_tts_quant: activeQuant });
    }
    if (path === "/setup/catalogue") return response({ revision: 1, status: "current" });
    if (path === "/settings/ui-lang") return response({});
    throw new Error(path);
  });
  await i18n.changeLanguage("en");
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
});
afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  vi.unstubAllGlobals();
});

const mount = () => act(async () => { root.render(createElement(ModelsSection, {})); });
const mode = (key: ModeKey) => container.querySelector<HTMLElement>(`[data-requirement="${key}"]`)!;
const click = (el: HTMLElement) => act(async () => { el.click(); });
const ask = (key: ModeKey) => click(mode(key).querySelector<HTMLButtonElement>("button[data-repair]")!);
const confirm = () => container.querySelector<HTMLButtonElement>('[role="alertdialog"] button:last-child')!;
const base = "qwen-base:Q8_0";
const switchQuant = () => act(async () => {
  const picker = container.querySelector<HTMLSelectElement>('[data-model="qwen3-tts"] select')!;
  picker.value = "qwen3-tts-q8_0";
  picker.dispatchEvent(new Event("change", { bubbles: true }));
});

it("invalidates confirmation, submits one exact repair and waits for fresh mode readiness", async () => {
  await mount();
  expect(mode("qwen-base:Q4_K_M").textContent).toContain(fmtBytes(1024));
  await ask("qwen-base:Q4_K_M");
  await switchQuant();
  expect(confirm()).toBeNull();
  expect(posts).toHaveLength(0);
  expect(container.querySelector('[data-model="qwen3-tts-design-q8_0"]')).not.toBeNull();
  for (const plan of modes("Q8_0", false)) {
    expect(mode(plan.key).textContent).toContain("shared codec");
    expect(mode(plan.key).textContent).toContain(fmtBytes(1024));
  }
  expect(mode("supertonic").textContent).toContain("Ready to speak");
  let finish!: (response: Response) => void;
  download = () => new Promise(resolve => { finish = resolve; });
  await ask(base);
  const button = confirm();
  await act(async () => { button.click(); button.click(); });
  expect(posts).toHaveLength(1);
  expect(posts[0].method).toBe("POST");
  expect(JSON.parse(String(posts[0].body))).toEqual({ requirement: base });
  const headers = new Headers(posts[0].headers);
  expect(headers.get("x-setup-target")).toBe("approved-" + base);
  expect(headers.get("x-speech-window")).toBe(WINDOW_ID);
  expect(headers.has("x-project-rev")).toBe(false);
  expect(headers.has("x-dictionary-rev")).toBe(false);
  rows = [...modes("Q8_0", true), row("supertonic", "style")];
  await act(async () => { finish(response({ download: { status: "completed" } })); });
  expect(mode(base).textContent).toContain("Ready to speak");
  expect(mode("qwen-base-ru:Q8_0").textContent).toContain("Russian stress adapter");
  expect(mode("qwen-custom:Q8_0").textContent).toContain("device module");
  expect(mode("qwen-design:Q8_0").textContent).toContain("native library");
  expect(mode("supertonic").textContent).toContain("voice styles");
});

it("can explicitly select repaired Q8 Base without a CustomVoice download", async () => {
  q8Complete = false;
  await mount();
  await switchQuant();
  expect(selections).toHaveLength(0);
  download = async () => {
    rows = [row(base), row("qwen-custom:Q8_0", "talker")];
    return response({ download: { requirement: base, status: "completed" } });
  };
  await ask(base);
  await click(confirm());
  expect(activeQuant).toBe("Q4_K_M");
  expect(selections).toHaveLength(0);
  expect(mode("qwen-custom:Q8_0").textContent).toContain("voice weights");
  let release!: () => void;
  selectionDelay = new Promise<void>(resolve => { release = resolve; });
  const enginesChanged = vi.fn();
  const unsubscribe = subscribeEngines(enginesChanged);
  await click(mode(base).querySelector<HTMLButtonElement>("[data-activate]")!);
  const picker = container.querySelector<HTMLSelectElement>('[data-model="qwen3-tts-q8_0"] select')!;
  expect(picker.disabled).toBe(true);
  await act(async () => {
    picker.value = "qwen3-tts";
    picker.dispatchEvent(new Event("change", { bubbles: true }));
    release();
  });
  expect(picker.disabled).toBe(false);
  unsubscribe();
  expect(enginesChanged).toHaveBeenCalled();
  expect(selections).toEqual([{ id: "qwen3-tts-q8_0" }]);
  expect(posts.map(post => JSON.parse(String(post.body)))).toEqual([{ requirement: base }]);
  await act(async () => root.render(null));
  await mount();
  expect(mode(base).textContent).toContain("Ready to speak");
  expect(mode(base).querySelector("[data-activate]")).toBeNull();
});

it.each(["graph", "config", "style"])("requires every Supertonic %s", async role => {
  const plan = row("supertonic");
  plan.parts.splice(plan.parts.findIndex(part => part.role === role), 1);
  rows = [plan];
  await mount();
  expect(mode("supertonic").textContent).toContain("Mode unavailable");
  expect(mode("supertonic").querySelector("button")).toBeNull();
});

it("discards a component confirmation when switching Qwen quantization", async () => {
  await mount();
  await click([...container.querySelectorAll<HTMLButtonElement>('[data-model="qwen3-tts-design"] button')]
    .find(button => button.textContent === i18n.t("settings.redownload"))!);
  expect(confirm()).not.toBeNull();
  await switchQuant();
  expect(confirm()).toBeNull();
  expect(posts).toHaveLength(0);
});

it("dismisses a stale component confirmation when another download starts", async () => {
  await mount();
  const open = () => click([...container.querySelectorAll<HTMLButtonElement>('[data-model="qwen3-tts-design"] button')]
    .find(button => button.textContent === i18n.t("settings.redownload"))!);
  const refresh = () => act(async () => { window.dispatchEvent(new Event(SELECTION_CHANGED)); });
  await open();
  expect(confirm()).not.toBeNull();
  downloading = true;
  await refresh();
  expect(confirm()).toBeNull();
  expect(posts).toHaveLength(0);
  downloading = false;
  await refresh();
  await open();
  await click(confirm());
  expect(posts).toHaveLength(1);
  expect(JSON.parse(String(posts[0].body))).toEqual({ ids: ["qwen3-tts-design"] });
});

it("rejects truncated ready rows for every mode", async () => {
  const incomplete = (key: ModeKey, absent: Role[], backend: Requirement["backend"] = "vulkan") => {
    const plan = row(key);
    return { ...plan, backend, parts: plan.parts.filter(part => !absent.includes(part.role)) };
  };
  rows = [
    incomplete("qwen-base:Q4_K_M", ["server", "codec"]),
    incomplete("qwen-base-ru:Q4_K_M", ["stress"]),
    incomplete("qwen-custom:Q4_K_M", ["module"]),
    incomplete("qwen-design:Q4_K_M", [], "cuda13"),
    incomplete("supertonic", ["style"]),
  ];
  await mount();
  for (const plan of rows) {
    expect(mode(plan.key).textContent).toContain("Mode unavailable");
    expect(mode(plan.key).querySelector("button")).toBeNull();
  }
  expect(posts).toHaveLength(0);
});

it("does not offer repairs for a missing external server or incomplete data", async () => {
  rows = [{ ...row("supertonic"), state: "blocked", reason: "external_server_missing" }];
  await mount();
  expect(mode("supertonic").textContent).toContain("External server missing");
  expect(mode("supertonic").querySelector("button")).toBeNull();
  expect(mode("qwen-base:Q4_K_M").textContent).toContain("Mode unavailable");
  expect(posts).toHaveLength(0);
});

it("allows CPU Q8 selection, blocks a known deficit and handles a server space error after refresh", async () => {
  fitsVram = false;
  q8Complete = false;
  freeBytes = 0;
  rows = [{ ...row(base, "talker"), backend: "cpu" }];
  download = async () => response({ code: "disk_space", detail: "fixture volume" }, 507);
  await mount();
  expect(container.querySelector<HTMLOptionElement>('option[value="qwen3-tts-q8_0"]')!.disabled).toBe(false);
  await switchQuant();
  expect(mode(base).querySelector<HTMLButtonElement>("button[data-repair]")!.disabled).toBe(true);
  expect(posts).toHaveLength(0);
  freeBytes = 100000;
  await click([...mode(base).querySelectorAll("button")].find(button => button.textContent === i18n.t("up08.retry"))!);
  expect(mode(base).querySelector<HTMLButtonElement>("button[data-repair]")!.disabled).toBe(false);
  await ask(base);
  await click(confirm());
  expect(posts).toHaveLength(1);
  expect(JSON.parse(String(posts[0].body))).toEqual({ requirement: base });
  expect(container.textContent).toContain("fixture volume");
});

it.each(["cpu", "vulkan"] as const)("applies device memory limits to the resolved %s backend", async backend => {
  fitsVram = false;
  const plan = row("qwen-base:Q4_K_M", "talker");
  plan.backend = backend;
  plan.parts.find(part => part.role === "talker")!.componentId = "qwen3-tts";
  rows = [plan];
  await mount();
  const repair = mode(plan.key).querySelector<HTMLButtonElement>("button[data-repair]")!;
  expect(repair.disabled).toBe(backend !== "cpu");
  await click(repair);
  if (backend === "cpu") await click(confirm());
  expect(posts).toHaveLength(backend === "cpu" ? 1 : 0);
});

it.each(["requirement_changed", "requirement_blocked"])("explains terminal %s in the interface language", async errorCode => {
  await act(async () => root.render(createElement(DownloadProgress, {
    job: { id: "job", ids: ["wide"], requirement: base, status: "failed", phase: "", speedBps: 0, waitingS: 0,
      parts: [], downloaded: 0, total: 0, startedAt: 0, updatedAt: 0, errorCode, error: "raw failure" },
    onPause: vi.fn(), onResume: vi.fn(),
  })));
  expect(container.textContent).toContain(i18n.t("synthesisSetup.changed"));
  expect(container.textContent).not.toContain("raw failure");
});

it("keeps legacy status usable", async () => {
  rows = undefined;
  await mount();
  expect(mode("supertonic")).toBeNull();
  expect(container.querySelector('[data-model="qwen3-tts"]')).not.toBeNull();
});

it("shows setup errors without treating a response as installation", async () => {
  download = async () => response({ code: "disk_space", detail: "fixture volume" }, 507);
  await expect(api.setupRequirement(base)).rejects.toBeInstanceOf(SetupError);
  await mount();
  await ask("qwen-base:Q4_K_M");
  await click(confirm());
  expect(container.textContent).toContain("fixture volume");
  expect(mode("qwen-base:Q4_K_M").textContent).toContain("shared codec");
});

it("resumes the saved job rather than authorizing a new backend for the mode", async () => {
  pausedRepair = true;
  download = async () => response({ code: "requirement_changed", detail: "obsolete" }, 409);
  await mount();
  await click([...container.querySelectorAll("button")].find(b => b.textContent === i18n.t("downloads.resume"))!);
  expect(posts.map(post => JSON.parse(String(post.body)))).toEqual([{ requirement: base }]);
  expect(new Headers(posts[0].headers).has("x-setup-target")).toBe(false);
  expect(container.textContent).toContain(i18n.t("synthesisSetup.changed"));
});

it("resumes only the recorded mode, or legacy IDs when there was no mode", async () => {
  const job = { id: "job", ids: ["wide"], status: "paused", phase: "", speedBps: 0, waitingS: 0,
    parts: [], downloaded: 0, total: 0, startedAt: 0, updatedAt: 0 } as const;
  const resume = vi.fn();
  const exact = vi.fn();
  for (const [requirement, onResumeRequirement] of [[base, undefined], [base, exact], [null, exact]] as const) {
    await act(async () => root.render(createElement(DownloadProgress, {
      job: { ...job, ids: ["wide"], parts: [], requirement }, onPause: vi.fn(), onResume: resume, onResumeRequirement,
    })));
    const button = container.querySelector("button");
    if (button) await click(button);
    else expect(container.textContent).toContain("Resume in Models");
    expect(resume).toHaveBeenCalledTimes(requirement ? 0 : 1);
  }
  expect(exact).toHaveBeenCalledExactlyOnceWith(base);
  expect(resume).toHaveBeenCalledWith(["wide"]);
});
