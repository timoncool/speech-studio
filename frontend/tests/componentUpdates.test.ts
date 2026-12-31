import { act, createElement } from "react";
import { afterAll, afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import type { Release } from "../src/lib/componentUpdates";
import { applyUiScale } from "../src/lib/uiScale";

const savedLang = localStorage.getItem("lang");
const htmlLang = document.documentElement.getAttribute("lang");
const zoom = document.documentElement.style.zoom;
const width = window.innerWidth;
const transport = vi.fn<typeof fetch>(async () => Response.json({}));
vi.stubGlobal("fetch", transport);
const { default: i18n } = await import("../src/lib/i18n");
const { default: ModelsSection } = await import("../src/components/setup/ModelsSection");
const { SELECTION_CHANGED } = await import("../src/lib/api");
const { fmtBytes } = await import("../src/lib/format");

const digest = "a".repeat(64);
const candidate = { revision: 987654321012345, digest: "b".repeat(64), updated_at: "2026-12-20", overrides_count: 103 };
const initial = { revision: 12345678901234, digest, status: "updated", check_status: "idle", candidate: null, can_rollback: true };
const row: Release = {
  unitId: "primary", releaseId: "old", version: "2026.04", variant: "q8_0", backend: "cpu",
  digest, kind: "model", family: "speech", label: { en: "Sample", ru: "Пример" },
  installedReleaseId: "old", selectedReleaseId: "new", runningReleaseId: "new", previousReleaseId: "old",
  held: true, busy: true, restartRequired: true, reason: null, downloadBytes: 1024,
  dependencies: [{ unitId: "shared", releaseId: "v3", variant: "cpu" }], actions: ["repair", "rollback", "select"],
};
const base = { active: null, components: [], updates: [], gpu: { cards: [] }, modelsDir: "models" };
const posts: [string, unknown][] = [];
let catalog: object;
let status: object;
let respond: (path: string) => Response | Promise<Response>;
let container: HTMLElement;
let selection: string;
const show = async (startOnTts = false) => {
  const view = await mount(createElement(ModelsSection));
  container = view.container;
  if (!startOnTts) await openUpdates();
  return view;
};
const openUpdates = async () => {
  await click(i18n.t("engineTable.engines"));
  const summary = [...container.querySelectorAll("summary")].find(el => el.textContent === i18n.t("up08.title"))!;
  await act(async () => summary.click());
};
const find = (label: string) => [...container.querySelectorAll("button")].find(el =>
  (el.getAttribute("aria-label") || el.textContent).split(": ")[0] === label || el.textContent === label);
const click = async (label: string) => {
  const button = find(label);
  expect(button, label).toBeDefined();
  await act(async () => { button!.focus(); button!.click(); });
};
const refresh = () => act(async () => { window.dispatchEvent(new Event(SELECTION_CHANGED)); });
beforeEach(async () => {
  await i18n.changeLanguage("en");
  posts.length = 0;
  catalog = initial;
  status = { ...base, packages: [] };
  selection = "Q4_K_M";
  respond = path => { throw new Error(path); };
  transport.mockReset().mockImplementation(async (url, init) => {
    const path = new URL(String(url), location.href).pathname;
    if (path === "/settings/ui-lang") return Response.json({});
    if (path === "/engine/capabilities") return Response.json({ selection: { qwen_tts_quant: selection } });
    if (path === "/setup/status") return Response.json(status);
    if (path === "/setup/catalogue") return Response.json(catalog);
    if (init?.method === "POST") posts.push([path, JSON.parse(String(init.body))]);
    return respond(path);
  });
});
afterEach(() => {
  document.documentElement.style.zoom = zoom;
  vi.unstubAllGlobals();
  vi.stubGlobal("fetch", transport);
});
afterAll(() => {
  vi.unstubAllGlobals();
  if (savedLang === null) localStorage.removeItem("lang");
  else localStorage.setItem("lang", savedLang);
  if (htmlLang === null) document.documentElement.removeAttribute("lang");
  else document.documentElement.lang = htmlLang;
});

it("checks, reviews full revisions across zoom and language changes and accepts only that pair", async () => {
  status = { ...base, packages: [], components: ["qwen3-tts", "qwen3-tts-q8_0"].map(id => ({
    id, name: id, installed: false, delivery: "download", fitsVram: true, size: 123, spaceNeeded: 123, bytesOnDisk: 0,
  })) };
  const view = await show(true);
  const variant = container.querySelector<HTMLSelectElement>('[data-model="qwen3-tts"] select')!;
  await act(async () => {
    variant.value = "qwen3-tts-q8_0";
    variant.dispatchEvent(new Event("change", { bubbles: true }));
  });
  await openUpdates();
  const details = [...container.querySelectorAll("summary")].find(el => el.textContent === i18n.t("uxcomponents.details"))!;
  await act(async () => details.click());
  expect(posts).toEqual([]);
  expect(container.textContent).toContain(String(initial.revision));
  respond = () => Response.json({ ...initial, check_status: "available", candidate });
  await click("Check for updates");
  expect(posts).toEqual([["/setup/catalogue/check", { offline: false }]]);
  expect(container.textContent).toContain("New catalogue available");
  expect(container.textContent).toContain(String(candidate.revision));
  expect(container.textContent).toContain("12/20/2026");
  expect(container.textContent).toContain("103");
  const accept = find("Accept catalogue")!;
  accept.focus();
  const reads = () => transport.mock.calls.filter(([url]) => String(url).includes("/setup/")).length;
  const before = reads();
  for (const [size, scale, lang] of [[375, 100, "ru"], [375, 150, "fr"], [width, 100, "en"]] as const) {
    await act(async () => {
      if (size !== window.innerWidth) {
        vi.stubGlobal("innerWidth", size);
        window.dispatchEvent(new Event("resize"));
      }
      applyUiScale(scale);
      await i18n.changeLanguage(lang);
    });
    await view.rerender(createElement(ModelsSection));
    expect(document.activeElement).toBe(accept);
    expect(accept.closest("details")?.open).toBe(true);
    expect(container.textContent).toContain(String(candidate.revision));
  }
  expect(reads()).toBe(before);
  respond = () => Response.json({ ...initial, revision: candidate.revision, digest: candidate.digest });
  await act(async () => { accept.click(); accept.click(); });
  expect(posts.slice(1)).toEqual([["/setup/catalogue/accept", { revision: candidate.revision, digest: candidate.digest }]]);
  expect(find("Accept catalogue")).toBeUndefined();
  expect(document.activeElement).toBe(find("Check for updates"));
  await click(i18n.t("settings.roleTts"));
  expect(container.querySelector<HTMLSelectElement>('[data-model="qwen3-tts-q8_0"] select')?.value).toBe("qwen3-tts-q8_0");
});

it("does not move focus back from outside the group when acceptance finishes", async () => {
  catalog = { ...initial, candidate, check_status: "available" };
  await show();
  let finish!: (response: Response) => void;
  respond = () => new Promise(resolve => { finish = resolve; });
  await click("Accept catalogue");
  expect(find("Check for updates")?.getAttribute("aria-disabled")).toBe("true");
  const outside = container.querySelector<HTMLButtonElement>('[role="tab"]')!;
  outside.focus();
  await act(async () => { finish(Response.json(initial)); });
  expect(document.activeElement).toBe(outside);
});

it("shows unavailable releases without inventing actions and ignores unrecognized categories", async () => {
  status = { ...base, packages: [
    { ...row, kind: "data", unitId: "official-voices", installedReleaseId: null, actions: [], reason: "abi_mismatch" },
    { ...row, kind: "tool", actions: [], reason: "external" },
    { ...row, kind: "adapter", actions: ["select"] },
  ] };
  await show();
  for (const label of ["Official voice pack", "Not in local storage", "Incompatible ABI", "External installation"]) {
    expect(container.textContent).toContain(label);
  }
  expect(container.querySelector("article button")).toBeNull();
  expect(find("Use this version")).toBeUndefined();
});

it("keeps trainer installation separate from selection and rejects a stale digest", async () => {
  const trainer: Release = { ...row, unitId: "voxcpm-runner", family: "tools", kind: "trainer",
    backend: "cuda13", variant: "cuda13-sm89", installedReleaseId: null, selected: null, selectedReleaseId: null,
    runningReleaseId: null, previousReleaseId: null, held: false, busy: false, restartRequired: false,
    dependencies: [], actions: ["install"] };
  status = { ...base, packages: [trainer, { ...trainer, unitId: "foreign" }] };
  await show();
  expect(container.querySelectorAll("article")).toHaveLength(1);
  expect(container.textContent).toContain("Training engine");
  expect(find("Use this version")).toBeUndefined();
  await click("Install without selecting");
  await click("Cancel");
  expect(posts).toEqual([]);
  await click("Install without selecting");
  respond = () => Response.json({ status });
  await click("Confirm");
  expect(posts).toEqual([["/setup/download", { package: { unitId: trainer.unitId, releaseId: "old",
    variant: trainer.variant, digest, action: "install", offline: false } }]]);
  status = { ...base, packages: [{ ...trainer, digest: candidate.digest }] };
  await refresh();
  expect(container.querySelector("article")).toBeNull();
});

it.each(["hold", "unhold", "install", "update"] as const)("sends only the authorized %s action in offline mode", async action => {
  status = { ...base, packages: [{ ...row, actions: [action], held: action === "unhold" }] };
  await show();
  respond = () => Response.json({ status });
  await act(async () => { container.querySelector<HTMLInputElement>('section input[type="checkbox"]')!.click(); });
  await click(i18n.t(`up08.${action}`));
  await click("Confirm");
  expect(posts).toEqual([["/setup/download", { package: {
    unitId: "primary", releaseId: "old", variant: "q8_0", digest, action, offline: true,
  } }]]);
});

it("reloads a replaced candidate without leaking diagnostics or accepting the replacement", async () => {
  catalog = { ...initial, candidate, check_status: "available" };
  await show();
  catalog = { ...initial, candidate: { ...candidate, revision: 12345, digest: "d".repeat(64) }, check_status: "available" };
  respond = () => Response.json({ code: "catalogue_changed", detail: "https://secret.local/token" }, { status: 409 });
  await click("Accept catalogue");
  expect(container.textContent).toContain("Catalogue changed");
  expect(container.textContent).toContain("v12345");
  expect(container.textContent).not.toContain("secret");
  expect(posts).toHaveLength(1);
});

it("retains the explained legacy action only on the old schema", async () => {
  status = base;
  catalog = { revision: 1, status: "updated" };
  await show();
  expect(find("Check for updates")).toBeUndefined();
  expect(container.textContent).toContain("one step");
  respond = () => Response.json(catalog);
  await click("Refresh catalogue");
  await click("Confirm");
  expect(posts).toEqual([["/setup/catalogue/refresh", {}]]);
});

it("distinguishes package rollback, shared dependencies and catalogue rollback; Escape restores focus", async () => {
  status = { ...base, packages: [row, { ...row, kind: "runtime", unitId: "shared", releaseId: "v3", dependencies: [], actions: [] },
    { ...row, kind: "trainer", label: { en: "Unsupported" } }] };
  await show();
  for (const value of ["Shared runtime", "may affect other components", "In use", "Version pinned", "Restart required", fmtBytes(1024)]) {
    expect(container.textContent).toContain(value);
  }
  expect(container.textContent).not.toContain("Unsupported");
  expect(find("Update and select after verification")).toBeUndefined();
  const revert = find("Revert catalogue");
  await click("Revert catalogue");
  expect(document.activeElement).toBe(find("Confirm"));
  await act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
  expect(document.activeElement).toBe(revert);
  expect(posts).toEqual([]);
  respond = () => Response.json(initial);
  await click("Revert catalogue");
  await click("Confirm");
  expect(posts).toEqual([["/setup/catalogue/rollback", {}]]);
  await click("Restore previous package");
  expect(container.querySelector('[role="alertdialog"]')?.textContent).toContain("old · q8_0");
  respond = () => Response.json({ status: { ...base, packages: [] } });
  const confirm = find("Confirm")!;
  await act(async () => { confirm.click(); confirm.click(); });
  expect(posts.slice(1)).toEqual([["/setup/download", { package: {
    unitId: "primary", releaseId: "old", variant: "q8_0", digest, action: "rollback", offline: false,
  } }]]);
  expect(find("Restore previous package")).toBeUndefined();
});

it("invalidates selection and package changes and sends only approved offline import fields", async () => {
  status = { ...base, packages: [row] };
  await show();
  await click("Repair this version");
  selection = "Q8_0";
  await refresh();
  expect(find("Confirm")).toBeUndefined();
  await click("Repair this version");
  status = { ...base, packages: [{ ...row, downloadBytes: 99 }] };
  await refresh();
  expect(find("Confirm")).toBeUndefined();
  await act(async () => { container.querySelector<HTMLInputElement>('section input[type="checkbox"]')!.click(); });
  respond = () => Response.json({ ...initial, check_status: "offline" });
  await click("Check for updates");
  await click("From folder: Repair this version");
  respond = path => Response.json(path === "/pick-folder" ? { dir: "D:/fixture" } : { status });
  await click("Confirm");
  expect(posts).toEqual([["/setup/catalogue/check", { offline: true }], ["/pick-folder", {}],
    ["/setup/import", { path: "D:/fixture", package: {
      unitId: "primary", releaseId: "old", variant: "q8_0", digest, action: "repair", offline: true,
    } }]]);
});

it.each([["offline_missing", "Local package files"], ["disk_space", "Not enough disk space"], ["busy", "In use"]])(
  "explains %s without raw error text", async (code, message) => {
    status = { ...base, packages: [row] };
    await show();
    respond = () => Response.json({ code, detail: "D:/secret" }, { status: 409 });
    await click("Repair this version");
    await click("Confirm");
    const alert = container.querySelector('[role="alert"]')!;
    expect(alert.textContent).toContain(message);
    expect(alert.textContent).not.toContain("secret");
  });

it("does not overwrite a later status with a delayed synchronous result", async () => {
  status = { ...base, packages: [row] };
  await show();
  let finish!: (value: Response) => void;
  respond = () => new Promise(resolve => { finish = resolve; });
  await click("Use this version");
  await click("Confirm");
  const old = status;
  status = { ...base, packages: [{ ...row, actions: ["unhold"] }] };
  await refresh();
  await act(async () => { finish(Response.json({ status: old })); });
  expect(find("Unpin version")).toBeDefined();
  expect(find("Use this version")).toBeUndefined();
});

it("keeps a repair addressed by id and attempt across an active job switch", async () => {
  const active = { id: "first", attempt: 1, ids: ["other"], position: null, status: "downloading", parts: [],
    phase: "", downloaded: 0, total: 100, speedBps: 0, waitingS: 0, startedAt: 0, updatedAt: 0 };
  const repair = { ...active, id: "second", ids: ["primary"], status: "queued", position: 1 };
  status = { ...base, packages: [row], active, queue: { revision: 1, items: [active] } };
  await show();
  respond = () => {
    status = { ...base, packages: [row], active, queue: { revision: 2, items: [active, repair] } };
    return Response.json({ download: repair });
  };
  await click("Repair this version");
  await click("Confirm");
  expect(container.textContent).toContain(i18n.t("queue84.remove"));
  const running = { ...repair, status: "downloading", position: null };
  status = { ...base, packages: [row], active: running, queue: { revision: 3, items: [running] } };
  await refresh();
  respond = () => Response.json({ download: running });
  await click(i18n.t("downloads.pause"));
  expect(posts).toEqual([["/setup/download", { package: {
    unitId: "primary", releaseId: "old", variant: "q8_0", digest, action: "repair", offline: false,
  } }], ["/setup/cancel", { id: "second", attempt: 1, action: "pause" }]]);
});
