import "./support/initialLanguage";
import { act } from "react";
import { expect, it, onTestFinished, vi } from "vitest";
import ModelsSection from "../src/components/setup/ModelsSection";
import { BASE, SELECTION_CHANGED } from "../src/lib/api";
import i18n from "../src/lib/i18n";
import { mount } from "./support/mounted";

const cpu = "t1-" + "a".repeat(64);
const auto = "t1-" + "b".repeat(64);
let serial = 0;
function fixture(modern = false) {
  const route_id = "route-" + ++serial;
  const row = { unitId: "audio8", variant: "q8", releaseId: "one", version: "1", digest: "d".repeat(64),
    backend: "any", family: "audio", kind: "model", label: { en: "Audio" },
    installedReleaseId: "one", selectedReleaseId: "one", previousReleaseId: null,
    runningReleaseId: null, busy: false, held: false, restartRequired: false, reason: null,
    actions: ["hold"], downloadBytes: 0, dependencies: [] };
  const pkg = { route_id, release_id: "one", generation: "generation", variant: "q8", revision: "original",
    unitId: "audio8", installed: true, selected: true, busy: false, downloadBytes: 0, targetId: cpu,
    files: [{ fileId: "runtime", bytes: 12, missing: false }] };
  const card = { kind: "cuda", backend: "cuda", capability: "8.6", state: "blocked", reason: "device_missing" };
  const route = { route_id, model: "Audio", engine: "audio.cpp", task: "tts", mode: "streaming",
    planned_backend: "cpu", revision: pkg.revision, selectable: true, requestedTargetId: cpu, plannedTargetId: cpu,
    previousTargetId: cpu, runningTargetId: cpu, pendingTargetId: "", restartRequired: false,
    profile_params: { session: {}, request: {} }, packages: [pkg],
    targets: [{ targetId: cpu, kind: "cpu", backend: "cpu", state: "ready" },
      { targetId: auto, kind: "auto", backend: "cpu", state: "ready" },
      ...["c", "d"].map(c => ({ ...card, targetId: "t1-" + c.repeat(64) }))] };
  const status = { components: [], gpu: { cards: [{ index: 5, name: "Test GPU", memoryMb: 8192 }], chosen: 5, reason: null },
    active: null, packages: [row], queue: { revision: serial + 100, items: [] },
    ...(modern && { engine_capabilities: { schema: 1, routes: [route] } }) };
  const posts: Record<string, string>[] = [];
  const reads: string[] = [];
  const server = {
    saved: "5",
    caps: async () => Response.json({ selection: { gpu_index: server.saved } }),
    post: async (body: Record<string, string>) => {
      if (!modern) {
        server.saved = body.value;
        return Response.json({ gpu_index: server.saved });
      }
      const receipt = { ...pkg, ...body, requestedTargetId: body.targetId, plannedTargetId: cpu, planId: "plan" };
      if (body.mode !== "plan") {
        route.requestedTargetId = body.targetId;
        route.revision = pkg.revision = "new";
        route.pendingTargetId = body.targetId;
        route.restartRequired = true;
      }
      return Response.json(receipt);
    },
  };
  const mock = vi.spyOn(globalThis, "fetch").mockImplementation(async (url, init) => {
    if (init?.method === "POST") {
      expect(url).toBe(BASE + "/engine/select");
      const body = JSON.parse(String(init.body));
      posts.push(body);
      return server.post(body);
    }
    reads.push(String(url));
    if (url === BASE + "/setup/catalogue") return Response.json({ revision: 1, digest: row.digest, status: "built-in", check_status: "idle" });
    if (url === BASE + "/setup/status") return Response.json(status);
    if (url === BASE + "/engine/capabilities") return server.caps();
    return Response.json({});
  });
  onTestFinished(() => mock.mockRestore());
  return { server, posts, reads, status, route, pkg, row };
}

async function key(element: HTMLElement, key: string) {
  await act(async () => {
    element.focus();
    element.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
  });
}
function group(root: HTMLElement, title: string) {
  return [...root.querySelectorAll("fieldset")].find(f => f.querySelector("legend")?.textContent?.includes(title))!;
}
async function refresh() {
  await act(async () => { window.dispatchEvent(new Event(SELECTION_CHANGED)); });
}

it("keeps physical 5 with one visible card, saves Auto once by keyboard and rejects a late read", async () => {
  const { server, posts, reads } = fixture();
  const view = await mount(<ModelsSection />);
  const field = group(view.container, i18n.t("downloads.gpuCard"));
  const [automatic, card] = field.querySelectorAll("input");
  expect(card.checked).toBe(true);
  expect(card.labels![0].textContent).toContain("5 · Test GPU");
  let finish!: () => void;
  const caps = server.caps;
  server.caps = () => new Promise(resolve => { finish = () => resolve(Response.json({ selection: { gpu_index: "5" } })); });
  await refresh();
  server.caps = caps;
  await key(card, "Home");
  expect(document.activeElement).toBe(automatic);
  expect(field.querySelector('[role="status"]')!.textContent).toContain("5 · Test GPU");
  expect(posts).toEqual([]);
  reads.length = 0;
  await key(field.querySelector("button")!, "Enter");
  await act(async () => finish());
  expect(posts).toEqual([{ key: "gpu_index", value: "auto" }]);
  expect(reads).toEqual(expect.arrayContaining([BASE + "/engine/capabilities", BASE + "/setup/status"]));
  expect(automatic.checked).toBe(true);
  await view.unmount();
  const reopened = await mount(<ModelsSection />);
  expect(group(reopened.container, i18n.t("downloads.gpuCard")).querySelector("input")!.checked).toBe(true);
});

it("does not equate process ordinal zero to saved 5; rereads a refused change", async () => {
  const { server, status, reads } = fixture();
  status.gpu.cards[0].index = 0;
  server.post = async () => Response.json({ code: "busy" }, { status: 409 });
  const view = await mount(<ModelsSection />);
  const field = group(view.container, i18n.t("downloads.gpuCard"));
  expect(field.querySelector('[role="status"]')!.textContent).toContain("5 · " + i18n.t("deviceTargets.unknown"));
  expect(field.textContent).toContain(i18n.t("deviceTargets.auto"));
  reads.length = 0;
  await key(field.querySelector("input")!, "Home");
  await key(field.querySelector("button")!, "Enter");
  expect(field.querySelector('[role="alert"]')).not.toBeNull();
  expect(field.querySelector("input")!.checked).toBe(false);
  expect(reads).toContain(BASE + "/setup/status");
});

async function open(route: string) {
  const view = await mount(<ModelsSection />);
  const selector = view.container.querySelector<HTMLSelectElement>('select[aria-label="' + i18n.t("modelSettings.title") + '"]')!;
  await act(async () => {
    selector.value = route;
    selector.dispatchEvent(new Event("change", { bubbles: true }));
  });
  return group(view.container, i18n.t("deviceTargets.title"));
}

it("shares a zero-byte plan across panels, preserves actual CPU until restart and prepares return separately", async () => {
  const { route, posts } = fixture(true);
  const first = await open(route.route_id);
  const second = await open(route.route_id);
  const [processor, automatic, missing, other] = first.querySelectorAll("input");
  expect(processor.checked).toBe(true);
  expect(missing.disabled && other.disabled).toBe(true);
  expect(missing.labels![0].textContent).not.toBe(other.labels![0].textContent);
  expect(first.textContent).not.toContain(cpu);
  await key(processor, "End");
  expect(automatic.checked).toBe(true);
  const action = (field: HTMLElement) => [...field.querySelectorAll("button")].at(-1)!;
  await key(action(first), "Enter");
  expect(route.requestedTargetId).toBe(cpu);
  expect(first.querySelector('[role="status"]')!.textContent).toContain(i18n.t("modelSettings.requested") + ": cpu");
  expect(action(second).textContent).toBe(i18n.t("up08.confirm"));
  await act(async () => { action(first).click(); action(second).click(); });
  expect(posts).toEqual([
    { route_id: route.route_id, release_id: "one", targetId: auto, mode: "plan", session: {}, request: {} },
    { route_id: route.route_id, release_id: "one", targetId: auto, planId: "plan", revision: "original", session: {}, request: {} },
  ]);
  expect(second.textContent).toContain(i18n.t("up08.restart"));
  expect(second.textContent).toContain(i18n.t("up08.running") + ": cpu");
  route.pendingTargetId = "";
  route.restartRequired = false;
  await refresh();
  expect(second.textContent).not.toContain(i18n.t("up08.restart"));
  await key(second.querySelector("button")!, "Enter");
  expect(second.querySelector("input")!.checked).toBe(true);
  expect(posts).toHaveLength(3);
  expect(posts[2]).toEqual({ route_id: route.route_id, release_id: "one", targetId: cpu, mode: "plan", session: {}, request: {} });
  expect(action(second).textContent).toBe(i18n.t("up08.confirm"));
});

it("distinguishes identical names by confirmed physical number and memory", async () => {
  const { status, posts } = fixture();
  status.gpu.cards.unshift({ index: 2, name: "Test GPU", memoryMb: 4096 });
  const view = await mount(<ModelsSection />);
  const field = group(view.container, i18n.t("downloads.gpuCard"));
  const [, first, second] = field.querySelectorAll("input");
  expect(first.labels![0].textContent).toContain("2 · Test GPU");
  expect(second.labels![0].textContent).toContain("5 · Test GPU");
  expect(second.checked).toBe(true);
  expect(posts).toEqual([]);
});

it.each(["busy", "offline_missing"] as const)("rereads after %s and keeps CPU rather than claiming Auto", async code => {
  const { route, server, reads, posts } = fixture(true);
  server.post = async () => Response.json({ code, detail: code }, { status: 409 });
  const field = await open(route.route_id);
  await key(field.querySelector("input")!, "End");
  reads.length = 0;
  await key([...field.querySelectorAll("button")].at(-1)!, "Enter");
  expect(field.querySelector('[role="alert"]')!.textContent).toContain(i18n.t(code === "busy" ? "up08.busy" : "targetChoice.offline"));
  expect(field.querySelector('[role="alert"]')!.textContent).not.toContain(code);
  expect(field.querySelector('[role="status"]')!.textContent).toContain(i18n.t("modelSettings.requested") + ": cpu");
  expect(reads).toContain(BASE + "/setup/status");
  expect(posts).toHaveLength(1);
});

it("shows only missing runtime and blocks busy or offline writes while changing language", async () => {
  const { route, pkg, row, posts } = fixture(true);
  Object.assign(pkg, { selected: false, installed: false, downloadBytes: 12, files: [
    { fileId: "runtime", bytes: 12, missing: true }, { fileId: "weights", bytes: 999, missing: false }],
    package: { unitId: row.unitId, releaseId: row.releaseId, variant: row.variant, digest: row.digest, action: "install", offline: false } });
  Object.assign(row, { installedReleaseId: null, selectedReleaseId: null, busy: true, reason: "offline_missing", downloadBytes: 12 });
  const field = await open(route.route_id);
  expect(field.textContent).toContain("runtime: 12");
  expect(field.textContent).not.toContain("weights");
  expect([...field.querySelectorAll("input")].every(item => item.disabled)).toBe(true);
  const lang = i18n.language;
  await act(async () => { await i18n.changeLanguage("ru"); });
  expect(field.textContent).toContain("Устройство");
  await act(async () => { await i18n.changeLanguage(lang); });
  expect(posts).toEqual([]);
});
