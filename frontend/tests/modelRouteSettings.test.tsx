import "./support/initialLanguage";
import { act } from "react";
import { expect, it, onTestFinished, vi } from "vitest";
import ModelsSection from "../src/components/setup/ModelsSection";
import { BASE, SELECTION_CHANGED, type QueueJob } from "../src/lib/api";
import i18n from "../src/lib/i18n";
import { mount } from "./support/mounted";

const digest = "d".repeat(64);
let revision = 0;
function fixture() {
  const row = { unitId: "audio8", variant: "q8", releaseId: "one", version: "1", digest,
    backend: "any", family: "audio", kind: "model", label: { en: "Audio" },
    installedReleaseId: "one", selectedReleaseId: "one", previousReleaseId: null as string | null,
    runningReleaseId: null, busy: false, held: false, restartRequired: false, reason: null,
    actions: ["hold"], downloadBytes: 0, dependencies: [] };
  const pkg = { route_id: "cpu-route", release_id: "one", generation: "generation", variant: "q8",
    unitId: "audio8", installed: true, selected: false, busy: false, downloadBytes: 0,
    files: [{ fileId: "weights", bytes: 12, missing: false }] };
  const cpu = { route_id: pkg.route_id, model: "Audio", engine: "audio.cpp", task: "tts", mode: "streaming",
    languages: ["en", "fr"], requested_backend: "cpu", planned_backend: "cpu", selectable: true,
    profile_params: { session: { incremental_streaming: { type: "boolean" } }, request: {
      seed: { type: "integer", minimum: 0, maximum: 100 }, stream_chunk_frames: { type: "integer", enum: [8] },
      adapter: { type: "boolean" },
    } }, packages: [pkg] };
  const card = { targetId: "opaque-A", backend: "cuda", capability: "8.6", kind: "cuda", state: "ready",
    requiredBytes: 70, availableBytes: 80 };
  const gpu = { ...cpu, route_id: "gpu-route", languages: ["fr"], planned_backend: "cuda", requested_backend: "gpu",
    targets: [card, { ...card, targetId: "opaque-B" }], requestedTargetId: "opaque-B", plannedTargetId: "opaque-B",
    revision: "fresh", packages: [{ ...pkg, route_id: "gpu-route", targetId: "opaque-B", revision: "fresh" }] };
  const status = { components: [], gpu: { cards: [] }, active: null, packages: [row],
    queue: { revision: ++revision, items: [] as QueueJob[] }, engine_capabilities: { schema: 1, routes: [cpu, gpu] } };
  const posts: Record<string, unknown>[] = [];
  const io = {
    post: async (body: Record<string, unknown>) => {
      if (body.mode === "plan") return Response.json({ ...gpu.packages[0], ...body, planId: "token", plannedTargetId: "opaque-B" });
      Object.assign(pkg, { selected: true, session: body.session, request: body.request });
      return Response.json({ ...pkg, ...body, plannedTargetId: gpu.plannedTargetId });
    },
  };
  const fetchMock = vi.spyOn(globalThis, "fetch").mockImplementation(async (url, init) => {
    if (init?.method === "POST") {
      const body = JSON.parse(String(init.body));
      posts.push(body);
      return io.post(body);
    }
    if (url === BASE + "/setup/catalogue") return Response.json({ revision: 1, digest, status: "built-in", check_status: "idle" });
    if (url === BASE + "/setup/status") return Response.json(status);
    return Response.json({ selection: {} });
  });
  onTestFinished(() => fetchMock.mockRestore());
  return { row, pkg, gpu, status, posts, io };
}

async function open() {
  const view = await mount(<ModelsSection />);
  const panel = () => view.container.querySelector<HTMLElement>(`section[aria-label="${i18n.t("modelSettings.title")}"]`)!;
  const choose = () => panel().querySelector<HTMLSelectElement>(`select[aria-label="${i18n.t("modelSettings.title")}"]`)!;
  const button = (text: string, parent = panel()) => [...parent.querySelectorAll("button")].find(b => b.textContent === text)!;
  const confirm = () => click(button(i18n.t("up08.confirm"), view.container));
  const apply = () => button(i18n.t("modelSettings.apply"));
  return { ...view, panel, choose, button, confirm, apply };
}
async function click(button: HTMLButtonElement) {
  expect(button.disabled).toBe(false);
  await act(async () => button.click());
}
async function change(input: HTMLSelectElement | HTMLInputElement, value: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(input), "value")!.set!.call(input, value);
    input.dispatchEvent(new Event(input instanceof HTMLInputElement ? "input" : "change", { bubbles: true }));
  });
}
async function refresh() {
  await act(async () => { window.dispatchEvent(new Event(SELECTION_CHANGED)); });
}

it("keeps legacy settings for an unknown schema", async () => {
  const { status } = fixture();
  status.engine_capabilities.schema = 2;
  const view = await open();
  expect(view.panel()).toBeNull();
  expect(view.container.querySelector('[role="tablist"]')).not.toBeNull();
});

it("shows the selected and installed IDs without inferring activation or starting work", async () => {
  const { row, pkg, status, posts } = fixture();
  const next = "future-release-742";
  row.selectedReleaseId = next;
  const view = await open();
  const selector = view.choose();
  selector.focus();
  await change(selector, "gpu-route");
  await change(selector, "cpu-route");
  expect(document.activeElement).toBe(selector);
  expect(selector.getAttribute("aria-label")).toBe(i18n.t("modelSettings.title"));
  expect(selector.previousElementSibling?.textContent).toContain(i18n.t("r34route.task") + ": tts");
  expect(selector.previousElementSibling?.textContent).toContain(i18n.t("r34route.engine") + ": audio.cpp");
  const summary = () => [...view.panel().querySelectorAll("p")].find(p =>
    !p.closest("details") && p.textContent?.includes(i18n.t("up08.selected") + ":"))!.textContent!;
  expect(summary()).toContain(i18n.t("up08.selected") + ": " + next);
  expect(summary()).toContain(i18n.t("up08.installed") + ": one");
  expect(summary()).not.toContain(i18n.t("modelSettings.active"));
  row.releaseId = pkg.release_id = next;
  row.installedReleaseId = next;
  pkg.selected = true;
  await refresh();
  expect(summary().split(next)).toHaveLength(2);
  expect(summary()).toContain(i18n.t("r34route.same"));
  expect(summary()).not.toContain(i18n.t("modelSettings.active"));
  Object.assign(status.engine_capabilities.routes[0], { running: true, runningReleaseId: next });
  await refresh();
  expect(summary()).toContain(i18n.t("modelSettings.active") + ": " + next);
  expect(posts).toEqual([]);
});

it("describes busy and held selection without bypassing the release lock", async () => {
  const { row, posts } = fixture();
  Object.assign(row, { selectedReleaseId: "future-912", busy: true, actions: ["select"] });
  const view = await open();
  await change(view.choose(), "gpu-route");
  const select = () => view.button(i18n.t("up08.select"));
  const description = () => document.getElementById(select().getAttribute("aria-describedby")!)!.textContent;
  expect(select().disabled).toBe(true);
  expect(description()).toContain(i18n.t("up08.busy"));
  expect(description()).toContain(i18n.t("r34route.wait"));
  Object.assign(row, { busy: false, held: true, actions: ["select", "unhold"] });
  await refresh();
  expect(select().disabled).toBe(true);
  expect(description()).toContain(i18n.t("up08.held"));
  expect(description()).toContain(i18n.t("up08.unhold"));
  expect(view.button(i18n.t("up08.unhold")).disabled).toBe(false);
  expect(posts).toEqual([]);
});

it("filters the same model and reopens both typed scopes without targets", async () => {
  const { posts } = fixture();
  const view = await open();
  const filters = view.panel().querySelectorAll("select");
  expect(view.container.querySelector('[role="tab"][aria-selected="true"]')?.textContent).toBe(i18n.t("settings.roleTts"));
  expect([...view.choose().options].map(option => option.value)).toEqual(["", "cpu-route", "gpu-route"]);
  await change(filters[1], "en");
  expect(view.choose().options).toHaveLength(2);
  await change(view.choose(), "cpu-route");
  const fields = view.panel().querySelectorAll<HTMLSelectElement>("fieldset select");
  expect(fields).toHaveLength(2);
  await change(fields[0], "false");
  await change(fields[1], "8");
  const seed = view.panel().querySelector("input")!;
  await change(seed, "101");
  expect(view.apply().disabled).toBe(true);
  await change(seed, "42");
  await click(view.apply());
  await view.confirm();
  expect(posts).toEqual([{ route_id: "cpu-route", release_id: "one",
    session: { incremental_streaming: false }, request: { seed: 42, stream_chunk_frames: 8 } }]);
  await view.unmount();
  const reopened = await open();
  await change(reopened.choose(), "cpu-route");
  expect(reopened.panel().querySelector("input")!.value).toBe("42");
  expect(reopened.panel().querySelector<HTMLSelectElement>("fieldset select")!.value).toBe("false");
});

it("binds the second target, never the first, and confirms the exact plan", async () => {
  const { posts } = fixture();
  const view = await open();
  await change(view.choose(), "gpu-route");
  await change(view.panel().querySelector('input[type="number"]')!, "6");
  await click(view.apply());
  expect(posts[0]).toMatchObject({ mode: "plan", targetId: "opaque-B", request: { seed: 6 } });
  await view.confirm();
  expect(posts[1]).toEqual({ route_id: "gpu-route", release_id: "one", session: {}, request: { seed: 6 },
    targetId: "opaque-B", revision: "fresh", planId: "token" });
});

function coldIndexFixture() {
  const { gpu, row, posts, io } = fixture();
  const pkg = gpu.packages[0];
  Object.assign(row, { unitId: "index_tts2_q8_0", variant: "q8_0", actions: [] });
  Object.assign(pkg, { unitId: row.unitId, variant: "q8_0", unitSelected: true });
  Object.assign(gpu, { model: "index_tts2", family: "index_tts2", engine: "audio.cpp", task: "tts",
    mode: "offline", profile_slug: "index_tail", profile_stage: "tts", identity_reason: "identity_unknown",
    selection_reason: "probe_required",
    generation: pkg.generation, release_id: pkg.release_id, canActivate: true, running: false,
    reason: "not_running", selectable: false, profile_params: { session: {}, request: {} } });
  return { gpu, row, pkg, posts, io };
}

it("requires explicit confirmation to activate a verified cold IndexTTS2 and refreshes the status", async () => {
  const { gpu, pkg, posts, io } = coldIndexFixture();
  gpu.packages.push({ ...pkg, release_id: "old", unitSelected: false } as typeof pkg);
  const changed = vi.fn();
  window.addEventListener(SELECTION_CHANGED, changed);
  onTestFinished(() => window.removeEventListener(SELECTION_CHANGED, changed));
  io.post = async body => {
    if (body.mode !== "plan") {
      Object.assign(pkg, { selected: true });
      Object.assign(gpu, { running: true, usable: true, selectable: true, reason: null, identity_reason: null,
        selection_reason: null, backend: "cuda", runningReleaseId: pkg.release_id, runningTargetId: "opaque-B" });
    }
    return Response.json({ ...pkg, ...body, selected: true, planId: "token", plannedTargetId: gpu.plannedTargetId });
  };
  const view = await open();
  await change(view.choose(), "gpu-route");
  expect(posts).toEqual([]);
  expect(view.panel().textContent).not.toContain(i18n.t("modelSettings.active"));
  expect(view.apply().hasAttribute("aria-describedby")).toBe(false);
  await click(view.apply());
  expect(posts[0]).toMatchObject({ mode: "plan", targetId: "opaque-B", session: {}, request: {} });
  await view.confirm();
  expect(posts[1]).toMatchObject({ planId: "token", revision: "fresh", targetId: "opaque-B", session: {}, request: {} });
  expect(changed).toHaveBeenCalledTimes(1);
  expect(view.panel().textContent).toContain(i18n.t("modelSettings.active"));
});

it.each(["permission", "model", "mode", "variant", "generation", "revision", "selected", "multiple",
  "fields", "identity", "held", "restart", "selection error"])("blocks cold IndexTTS2 on %s", async scenario => {
  const { gpu, row, pkg, posts } = coldIndexFixture();
  if (scenario === "permission") Object.assign(gpu, { canActivate: false });
  if (scenario === "model") gpu.model = "other";
  if (scenario === "mode") gpu.mode = "streaming";
  if (scenario === "variant") { pkg.variant = "q4"; row.variant = "q4"; }
  if (scenario === "generation") Object.assign(gpu, { generation: "stale" });
  if (scenario === "revision") pkg.revision = "stale";
  if (scenario === "selected") Object.assign(pkg, { unitSelected: false });
  if (scenario === "multiple") gpu.packages.push({ ...pkg, release_id: "old", unitSelected: true } as typeof pkg);
  if (scenario === "fields") Object.assign(pkg, { session: {}, request: { seed: 1 } });
  if (scenario === "identity") Object.assign(gpu, { identity_reason: "generation_changed" });
  if (scenario === "held") row.held = true;
  if (scenario === "restart") Object.assign(pkg, { restartRequired: true });
  if (scenario === "selection error") Object.assign(gpu, { selection_reason: "target_conflict" });
  const view = await open();
  await change(view.choose(), "gpu-route");
  expect([...view.panel().querySelectorAll("button")].every(button =>
    button.textContent !== i18n.t("modelSettings.apply") || button.disabled)).toBe(true);
  expect(posts).toEqual([]);
});

it("surfaces a rejected cold activation plan without confirmation", async () => {
  const { posts, io } = coldIndexFixture();
  io.post = async () => Response.json({ reason: "target_conflict" });
  const view = await open();
  await change(view.choose(), "gpu-route");
  await click(view.apply());
  expect(posts).toHaveLength(1);
  expect(view.container.querySelector('[role="alertdialog"]')).toBeNull();
  expect(view.panel().querySelector('[role="alert"]')?.textContent).toContain("target_conflict");
});

it("discards a cold plan when the target changes while it is pending", async () => {
  const { gpu, pkg, posts, io } = coldIndexFixture();
  let finish!: () => void;
  io.post = body => new Promise(resolve => { finish = () => resolve(Response.json({ ...pkg, ...body,
    planId: "token", plannedTargetId: "opaque-B" })); });
  const view = await open();
  await change(view.choose(), "gpu-route");
  await click(view.apply());
  gpu.plannedTargetId = gpu.requestedTargetId = pkg.targetId = "opaque-A";
  gpu.revision = pkg.revision = "new";
  await refresh();
  await act(async () => finish());
  expect(view.container.querySelector('[role="alertdialog"]')).toBeNull();
  expect(posts).toHaveLength(1);
});

it("does not confirm a cold plan after the selected target changes", async () => {
  const { gpu, pkg, posts, io } = coldIndexFixture();
  io.post = async body => Response.json({ ...pkg, ...body, planId: "token", plannedTargetId: "opaque-B" });
  const view = await open();
  await change(view.choose(), "gpu-route");
  await click(view.apply());
  expect(view.container.querySelector('[role="alertdialog"]')).not.toBeNull();
  gpu.plannedTargetId = gpu.requestedTargetId = pkg.targetId = "opaque-A";
  gpu.revision = pkg.revision = "new";
  await refresh();
  const confirm = [...view.container.querySelectorAll("button")].find(button => button.textContent === i18n.t("up08.confirm"));
  expect(!confirm || confirm.disabled).toBe(true);
  expect(posts).toHaveLength(1);
});

it("rejects a missing target and insufficient memory", async () => {
  const { gpu, posts } = fixture();
  gpu.targets[1].availableBytes = 1;
  const view = await open();
  await change(view.choose(), "gpu-route");
  expect(view.panel().textContent).toContain("insufficient_vram");
  expect(view.apply().disabled).toBe(true);
  gpu.targets.pop();
  await refresh();
  expect(view.panel().textContent).toContain("target_missing");
  expect(view.apply().disabled).toBe(true);
  expect(posts).toEqual([]);
});

it("discards a delayed plan after switching backend", async () => {
  const { io } = fixture();
  const reply = io.post;
  let finish!: () => void;
  io.post = body => new Promise(resolve => { finish = () => resolve(reply(body)); });
  const view = await open();
  await change(view.choose(), "gpu-route");
  await click(view.apply());
  await change(view.panel().querySelectorAll("select")[2], "cpu");
  await act(async () => finish());
  expect(view.container.querySelector('[role="alertdialog"]')).toBeNull();
  expect(view.choose().options).toHaveLength(2);
});

it("restores focus on cancel, surfaces offline errors and sends only the offered rollback", async () => {
  const { row, posts, io } = fixture();
  row.previousReleaseId = "one";
  row.selectedReleaseId = "two";
  row.actions = ["rollback"];
  io.post = async () => { throw new TypeError("offline"); };
  const view = await open();
  await change(view.choose(), "cpu-route");
  const rollback = view.button(i18n.t("up08.rollback"));
  await click(rollback);
  await click(view.button(i18n.t("common.cancel"), view.container));
  expect(document.activeElement).toBe(rollback);
  expect(posts).toEqual([]);
  await click(rollback);
  await view.confirm();
  expect(posts[0].package).toMatchObject({ action: "rollback", releaseId: "one", digest });
  expect(view.panel().querySelector('[role="alert"]')).not.toBeNull();
});

it("tracks only the returned queue id across reopening, cancellation and a device change", async () => {
  const { row, gpu, io, status, posts } = fixture();
  Object.assign(row, { actions: ["install"], installedReleaseId: null, selectedReleaseId: null, downloadBytes: 3 });
  const pkg = gpu.packages[0];
  pkg.files.push({ fileId: "missing", bytes: 3, missing: true });
  Object.assign(pkg, { installed: false, downloadBytes: 3, package: { action: "install", offline: false,
    releaseId: "one", unitId: "audio8", variant: "q8", digest } });
  const job: QueueJob = { id: "mine", ids: ["audio8"], status: "queued", position: 2, attempt: 1, phase: "",
    parts: [], downloaded: 0, total: 3, waitingS: 0, speedBps: 0, startedAt: 1, updatedAt: 1 };
  const other = { ...job, id: "other", position: 1 };
  io.post = async body => {
    if (body.package) status.queue.items = [other, job];
    else Object.assign(body.id === "other" ? other : job, { status: "cancelled", position: null });
    return Response.json({ download: job });
  };
  const view = await open();
  await change(view.choose(), "gpu-route");
  await click(view.button(i18n.t("up08.install")));
  expect(posts).toEqual([]);
  await view.confirm();
  expect(posts[0].package).toMatchObject({ action: "install", offline: false });
  await view.unmount();
  gpu.plannedTargetId = gpu.requestedTargetId = pkg.targetId = "opaque-A";
  gpu.revision = pkg.revision = "changed";
  const next = await open();
  await click(next.button(i18n.t("modelSettings.back")));
  expect(next.choose().value).toBe("gpu-route");
  expect(next.panel().textContent).toContain(i18n.t("up08.changed"));
  await click(next.button(i18n.t("queue84.remove"), next.container));
  expect(posts[1]).toMatchObject({ id: "other", action: "cancel" });
  expect(next.panel().textContent).toContain("mine");
  expect(next.panel().textContent).not.toContain(i18n.t("url.cancelled"));
  await click(next.button(i18n.t("queue84.remove"), next.container));
  expect(next.panel().textContent).toContain(i18n.t("url.cancelled"));
  expect(next.choose().value).toBe("gpu-route");
  expect(posts).toHaveLength(3);
});

it("requires a verified receipt after completion and keeps profile activation explicit", async () => {
  const { status, pkg, posts, io, row } = fixture();
  Object.assign(row, { actions: ["install"], installedReleaseId: null, selectedReleaseId: null, downloadBytes: 12 });
  pkg.files[0].missing = true;
  Object.assign(pkg, { installed: false, downloadBytes: 12, package: { action: "install", offline: false,
    releaseId: "one", unitId: "audio8", variant: "q8", digest } });
  const job: QueueJob = { id: "receipt", ids: ["weights"], status: "completed", position: null, attempt: 1, phase: "",
    parts: [], downloaded: 12, total: 12, waitingS: 0, speedBps: 0, startedAt: 1, updatedAt: 2 };
  io.post = async () => {
    status.queue.items = [job];
    return Response.json({ download: job });
  };
  const view = await open();
  await change(view.choose(), "cpu-route");
  expect(view.panel().textContent).toContain(i18n.t("up08.selected") + ": " + i18n.t("queue84.unknown"));
  expect(view.panel().textContent).toContain(i18n.t("up08.installed") + ": " + i18n.t("queue84.unknown"));
  expect(view.panel().textContent).not.toContain(i18n.t("r34route.same"));
  await click(view.button(i18n.t("up08.install")));
  await view.confirm();
  expect(view.panel().textContent).toContain(i18n.t("downloads.completed"));
  expect(view.apply().disabled).toBe(true);
  Object.assign(row, { installedReleaseId: "one", actions: ["select"], downloadBytes: 0 });
  pkg.files[0].missing = false;
  Object.assign(pkg, { installed: true, downloadBytes: 0, package: null });
  await refresh();
  expect(view.apply().disabled).toBe(false);
  expect(posts).toHaveLength(1);
});

it.each(["hold", "unhold", "rollback"] as const)("refreshes the package after confirmed %s", async action => {
  const { status, posts, io, row } = fixture();
  row.actions = [action];
  row.held = action === "unhold";
  if (action === "rollback") {
    row.previousReleaseId = "one";
    row.selectedReleaseId = "two";
  }
  io.post = async () => {
    row.actions = [];
    row.selectedReleaseId = "one";
    row.held = action === "hold";
    return Response.json({ status });
  };
  const view = await open();
  await change(view.choose(), "cpu-route");
  await click(view.button(i18n.t(`up08.${action}`)));
  await view.confirm();
  expect(posts[0].package).toMatchObject({ action, releaseId: "one", digest });
  expect(view.panel().textContent).toContain(i18n.t("up08.selected") + ": one");
  expect(view.panel().textContent?.includes(i18n.t("up08.held"))).toBe(action === "hold");
});
